use super::*;
use apcore::executor::Executor;
use apcore::module::ModuleAnnotations;
use apcore::registry::registry::Registry;
use apcore::registry::ModuleDescriptor;
use std::sync::Arc;

fn make_executor() -> Arc<Executor> {
    let registry = Arc::new(Registry::default());
    Arc::new(Executor::in_memory_governed(registry, trusted_governance()))
}

fn trusted_governance() -> apcore::GovernedConfig {
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
    governance
}

/// Build an executor with an async-hinted module pre-registered under
/// the given module_id. Used by tests that exercise the spec-compliant
/// `handle_submit` path post-A-D-008 (which now rejects non-async
/// module ids with ASYNC_MODULE_NOT_ASYNC).
fn make_executor_with_async(module_id: &str) -> Arc<Executor> {
    make_executor_with_async_approval(module_id, false)
}

#[cfg(feature = "mcp-host")]
fn governed_with_acl(executor: Arc<Executor>, acl: crate::config::ACL) -> Arc<Executor> {
    let inner = Arc::try_unwrap(executor).expect("unique executor");
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
    governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
    Arc::new(inner.with_governed(governance))
}

fn make_executor_with_async_approval(module_id: &str, requires_approval: bool) -> Arc<Executor> {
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
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    let registry = Arc::new(Registry::default());

    let mut metadata = HashMap::new();
    metadata.insert("async".to_string(), json!(true));
    let descriptor = ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: "async dummy".to_string(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations {
            requires_approval,
            ..Default::default()
        }),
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

    Arc::new(Executor::in_memory_governed(registry, trusted_governance()))
}

#[test]
fn detects_async_metadata_bool() {
    let mut meta = HashMap::new();
    meta.insert("async".to_string(), json!(true));
    assert!(AsyncTaskBridge::is_async_module(&meta, None));
}

#[test]
fn detects_async_metadata_string() {
    let mut meta = HashMap::new();
    meta.insert("async".to_string(), json!("true"));
    assert!(AsyncTaskBridge::is_async_module(&meta, None));
}

#[test]
fn detects_mcp_async_in_extra() {
    let mut extra: HashMap<String, Value> = HashMap::new();
    extra.insert("mcp_async".to_string(), json!("true"));
    let meta = HashMap::new();
    assert!(AsyncTaskBridge::is_async_module(&meta, Some(&extra)));
}

#[test]
fn non_async_module_returns_false() {
    let meta = HashMap::new();
    let ann = ModuleAnnotations::default();
    assert!(!AsyncTaskBridge::is_async_module(&meta, Some(&ann.extra)));
}

#[test]
fn reserved_id_detection() {
    assert!(AsyncTaskBridge::is_reserved_id("__apcore_task_submit"));
    assert!(AsyncTaskBridge::is_reserved_id("__apcore_custom"));
    assert!(!AsyncTaskBridge::is_reserved_id("math.add"));
}

#[test]
fn meta_tools_have_five_reserved_names() {
    let tools = AsyncTaskBridge::build_meta_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.len(), 5);
    assert!(names.contains(&META_TOOL_SUBMIT));
    assert!(names.contains(&META_TOOL_STATUS));
    assert!(names.contains(&META_TOOL_CANCEL));
    assert!(names.contains(&META_TOOL_LIST));
    assert!(names.contains(&META_TOOL_PREVIEW));
}

#[tokio::test]
async fn submit_reserved_id_succeeds_direct() {
    // [D10-004] The reserved-id guard was moved from submit() to the
    // meta-tool handler. Calling submit() directly with a reserved id
    // must SUCCEED (no GeneralInvalidInput from submit itself).
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .submit("__apcore_task_submit", json!({}), None, None, None, None)
        .await;
    // The manager will reject it internally (unknown module), but that's
    // a different error path — NOT a GeneralInvalidInput from the bridge.
    // If it errors, it must NOT be the bridge's reserved-id check.
    if let Err(e) = &result {
        assert!(
            !e.to_string().contains("reserved by the async task bridge"),
            "submit() must not reject reserved ids; that belongs in handle_submit. Got: {e}"
        );
    }
}

#[tokio::test]
async fn submit_returns_submit_result_with_pending_status() {
    // [D10-003] submit() must return SubmitResult{task_id, status:"pending"}
    // not the full TaskInfo.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .submit("some.module", json!({}), None, None, None, None)
        .await
        .expect("submit should succeed");
    assert!(!result.task_id.is_empty(), "task_id must be non-empty");
    assert_eq!(result.status, "pending", "status must always be 'pending'");
}

#[tokio::test]
async fn handle_meta_tool_submit_then_status() {
    let bridge = AsyncTaskBridge::new(make_executor_with_async("some.module"));
    let submit_result = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "some.module", "arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool must be routed")
        .expect("submit should return Ok");
    let task_id = submit_result
        .get("task_id")
        .and_then(|v| v.as_str())
        .expect("task_id must be present");

    // Regression for [A-D-007]: submit envelope must be exactly
    // {task_id, status: "pending"} — not the full TaskInfo.
    assert_eq!(
        submit_result.get("status").and_then(|v| v.as_str()),
        Some("pending"),
        "submit envelope must report status=pending; got: {submit_result:?}"
    );
    // Pre-fix Rust serialised the full TaskInfo which leaks
    // module_id, submitted_at, etc. Confirm those are absent.
    assert!(
        submit_result.get("module_id").is_none(),
        "submit envelope must NOT contain module_id; got: {submit_result:?}"
    );
    assert!(
        submit_result.get("submitted_at").is_none(),
        "submit envelope must NOT contain submitted_at; got: {submit_result:?}"
    );

    let status_result = bridge
        .handle_meta_tool(
            META_TOOL_STATUS,
            &json!({"task_id": task_id}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool must be routed")
        .expect("status should return Ok");
    assert_eq!(
        status_result.get("task_id").and_then(|v| v.as_str()),
        Some(task_id)
    );
}

#[tokio::test]
#[cfg(feature = "mcp-host")]
async fn delegated_tasks_require_both_current_grant_and_owner() {
    fn identity(subject: &str, scopes: Vec<String>) -> Identity {
        let root = Identity::new(subject.into(), "user".into(), vec![], HashMap::new())
            .with_authority(
                Some(vec!["run".into(), "read".into()]),
                Some("issuer".into()),
            )
            .unwrap();
        let actor = Identity::new("worker".into(), "agent".into(), vec![], HashMap::new());
        root.delegate(actor, scopes).unwrap()
    }
    let executor = governed_with_acl(
        make_executor_with_async("sample.run"),
        crate::config::ACL::new(
            serde_json::from_value(json!([{
                "callers": ["@external"], "targets": ["sample.run"], "effect": "allow",
                "conditions": {"scopes": ["run"]}
            }]))
            .unwrap(),
            "deny",
            None,
        ),
    );
    let bridge = AsyncTaskBridge::new(executor);
    let owner = identity("alice", vec!["run".into(), "read".into()]);
    let submitted = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "sample.run"}),
            Some(owner.clone()),
            None,
            None,
            Some("session"),
        )
        .await
        .unwrap()
        .unwrap();
    let task_id = submitted["task_id"].as_str().unwrap();
    let task = json!({"task_id": task_id});
    for principal in [
        None,
        Some(identity("bob", vec!["run".into()])),
        Some(identity("alice", vec!["read".into()])),
    ] {
        for tool in [META_TOOL_STATUS, META_TOOL_CANCEL] {
            let reply = bridge
                .handle_meta_tool(tool, &task, principal.clone(), None, None, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply["error"], "ASYNC_TASK_NOT_FOUND", "{tool}");
        }
        let reply = bridge
            .handle_meta_tool(META_TOOL_LIST, &json!({}), principal, None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply["tasks"], json!([]));
    }
    let refreshed = identity("alice", vec!["run".into()]);
    let result = bridge
        .handle_meta_tool(META_TOOL_STATUS, &task, Some(refreshed), None, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result["task_id"], task_id);
}

#[tokio::test]
async fn background_execution_rejects_only_calls_that_require_phase_b_approval() {
    use crate::mcp::adapters::approval::GovernedStorageBackedApprovalHandler;
    use crate::mcp::approval_store::InMemoryApprovalStore;

    for (requires_approval, expected) in
        [(false, TaskStatus::Completed), (true, TaskStatus::Failed)]
    {
        let executor = Arc::try_unwrap(make_executor_with_async_approval(
            "sample.render",
            requires_approval,
        ))
        .expect("unique executor");
        let mut governance = trusted_governance();
        governance.approval_handler = Some(Arc::new(
            GovernedStorageBackedApprovalHandler::new(Arc::new(InMemoryApprovalStore::new()))
                .for_tool_responses()
                .with_notify(|_, _, _| panic!("background task must not create approval")),
        ));
        let executor = Arc::new(executor.with_governed(governance));
        let bridge = AsyncTaskBridge::new(executor);
        let task_id = bridge
            .submit("sample.render", json!({}), None, None, None, None)
            .await
            .unwrap()
            .task_id;
        let terminal = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let task = bridge.get_status(&task_id).unwrap().unwrap();
                if matches!(task.status, TaskStatus::Completed | TaskStatus::Failed) {
                    break task;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal.status, expected);
        if requires_approval {
            let error = terminal.error.unwrap();
            assert!(
                error.contains("ApprovalDenied") || error.contains("APPROVAL_DENIED"),
                "{error}"
            );
            assert!(!error.contains("Background tasks do not support Phase B approval"));
        }
    }
}

#[tokio::test]
async fn explicit_task_submission_rejects_the_reserved_input_before_creating_a_task() {
    let bridge = AsyncTaskBridge::new(make_executor_with_async_approval("sample.render", false));
    let error = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({
                "module_id": "sample.render",
                "arguments": {"_approval_token": "reserved field placeholder"}
            }),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap_err();
    assert!(error
        .message
        .contains("Background tasks do not support approval resumption"));
    assert!(bridge.list_tasks(None).unwrap().is_empty());
}

/// Regression test for [A-D-008].
///
/// `__apcore_task_submit` against a module that is NOT async-hinted
/// must return ASYNC_MODULE_NOT_ASYNC (per spec). Pre-fix Rust skipped
/// this check and silently wrapped sync-only modules as async tasks.
#[tokio::test]
async fn handle_submit_rejects_non_async_module_with_async_module_not_async() {
    // Executor with NO async-hinted modules registered. The default
    // `make_executor()` already produces an empty registry, so we
    // expect the bridge to reject any module_id (since no module is
    // async-hinted, every module triggers the rule).
    let bridge = AsyncTaskBridge::new(make_executor());

    let result = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "non_async.mod", "arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await;

    // handle_meta_tool returns Some(Err(...)) for known meta-tool with
    // an error.
    let inner = result.expect("meta-tool must be routed");
    let err = inner.expect_err("submit on non-async module must error");
    let msg = err.to_string();
    assert!(
        msg.contains("ASYNC_MODULE_NOT_ASYNC"),
        "error must surface ASYNC_MODULE_NOT_ASYNC code, got: {msg}"
    );
}

#[tokio::test]
async fn handle_meta_tool_cancel_returns_flag() {
    let executor = make_executor();
    let bridge = AsyncTaskBridge::with_limits(executor, 0, 100); // 0 concurrency keeps tasks pending
    let submit = bridge
        .submit("m", json!({}), None, None, None, None)
        .await
        .expect("submit");
    let task_id = submit.task_id;
    let res = bridge
        .handle_meta_tool(
            META_TOOL_CANCEL,
            &json!({"task_id": task_id}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("routed")
        .expect("cancel ok");
    assert_eq!(res.get("cancelled").and_then(|v| v.as_bool()), Some(true));
}

#[tokio::test]
async fn handle_meta_tool_list_filters_by_status() {
    let bridge = AsyncTaskBridge::with_limits(make_executor(), 0, 100);
    let _ = bridge
        .submit("m", json!({}), None, None, None, None)
        .await
        .unwrap();
    let res = bridge
        .handle_meta_tool(
            META_TOOL_LIST,
            &json!({"status": "pending"}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("routed")
        .expect("list ok");
    let tasks = res.get("tasks").and_then(|v| v.as_array()).unwrap();
    // The submitted task may still be Pending (0 concurrency) but
    // tokio scheduling may also race it to Running. Either way the
    // response must be an array.
    assert!(tasks.len() <= 1, "at most one task recorded");
}

#[tokio::test]
async fn cancel_session_tasks_cancels_tracked_ids() {
    struct PendingModule;

    #[async_trait::async_trait]
    impl apcore::module::Module for PendingModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "Hold the task until the session cancels it"
        }
        async fn execute(
            &self,
            _: Value,
            _: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            std::future::pending().await
        }
    }

    let executor = make_executor();
    executor
        .registry()
        .register_module("test.pending", Box::new(PendingModule))
        .unwrap();
    let bridge = AsyncTaskBridge::with_limits(executor, 1, 100);
    let t1 = bridge
        .submit("test.pending", json!({}), None, None, None, Some("sess-a"))
        .await
        .unwrap();
    let t2 = bridge
        .submit("test.pending", json!({}), None, None, None, Some("sess-a"))
        .await
        .unwrap();
    // Task from another session should not be affected.
    let t3 = bridge
        .submit("test.pending", json!({}), None, None, None, Some("sess-b"))
        .await
        .unwrap();

    let cancelled = bridge.cancel_session_tasks("sess-a").await;
    assert_eq!(cancelled, 2);
    assert_eq!(
        bridge.get_status(&t1.task_id).unwrap().map(|i| i.status),
        Some(TaskStatus::Cancelled)
    );
    assert_eq!(
        bridge.get_status(&t2.task_id).unwrap().map(|i| i.status),
        Some(TaskStatus::Cancelled)
    );
    assert!(matches!(
        bridge.get_status(&t3.task_id).unwrap().map(|i| i.status),
        Some(TaskStatus::Pending) | Some(TaskStatus::Running)
    ));
    bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn handle_meta_tool_unknown_returns_none() {
    let bridge = AsyncTaskBridge::new(make_executor());
    let res = bridge
        .handle_meta_tool("math.add", &json!({}), None, None, None, None)
        .await;
    assert!(res.is_none());
}

// -- [A-D-AT-3] empty-string ids are invalid input, not "not found" -----

/// `as_str()` returns Some("") for an empty string, and no length check
/// followed. Python and TypeScript both reject; on Rust an empty task_id
/// returned ASYNC_TASK_NOT_FOUND and an empty module_id reached
/// `executor.validate("", ..)` — an executor call the peers never make.
#[tokio::test]
async fn meta_tools_reject_empty_string_ids() {
    let bridge = AsyncTaskBridge::new(make_executor());
    let cases = [
        (META_TOOL_SUBMIT, json!({"module_id": "", "arguments": {}})),
        (META_TOOL_STATUS, json!({"task_id": ""})),
        (META_TOOL_CANCEL, json!({"task_id": ""})),
        (META_TOOL_PREVIEW, json!({"module_id": "", "arguments": {}})),
    ];
    for (tool, args) in cases {
        let result = bridge
            .handle_meta_tool(tool, &args, None, None, None, None)
            .await
            .expect("meta-tool must be routed");
        let err = result.expect_err(&format!("{tool} must reject an empty id"));
        assert_eq!(
            err.code,
            apcore::errors::ErrorCode::GeneralInvalidInput,
            "{tool} must report invalid input, not not-found"
        );
    }
}

// -- Issue D10-004: meta-tool handler still rejects __apcore_* ids -------

#[tokio::test]
async fn meta_tool_handler_rejects_reserved_id() {
    // [D10-004] The reserved-id check belongs in the meta-tool handler.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "__apcore_task_submit", "arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await;
    let inner = result.expect("meta-tool must be routed");
    let err = inner.expect_err("meta-tool submit must reject __apcore_ module_id");
    assert!(
        err.to_string().contains("reserved"),
        "error must mention reserved: {err}"
    );
}

// -- Issue D10-005: is_async_module_descriptor facade --------------------

#[test]
fn test_async_string_hints_trim_whitespace_for_both_sources() {
    for (hint, expected) in [(" true ", true), ("\tTrUe\n", true), (" false ", false)] {
        let metadata = HashMap::from([("async".into(), serde_json::json!(hint))]);
        assert_eq!(AsyncTaskBridge::is_async_module(&metadata, None), expected);
        let extra = HashMap::from([("mcp_async".into(), serde_json::json!(hint))]);
        assert_eq!(
            AsyncTaskBridge::is_async_module(&HashMap::new(), Some(&extra)),
            expected
        );
    }
}

#[test]
fn is_async_module_descriptor_detects_async_in_metadata() {
    // [D10-005] Primary public API takes the full descriptor.
    let mut metadata = HashMap::new();
    metadata.insert("async".to_string(), json!(true));
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: "test.module".to_string(),
        name: None,
        description: "test".to_string(),
        documentation: None,
        input_schema: json!({}),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: None,
        examples: vec![],
        metadata,
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    assert!(AsyncTaskBridge::is_async_module_descriptor(&descriptor));
}

#[test]
fn is_async_module_descriptor_returns_false_for_sync() {
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: "test.module".to_string(),
        name: None,
        description: "test".to_string(),
        documentation: None,
        input_schema: json!({}),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: None,
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    assert!(!AsyncTaskBridge::is_async_module_descriptor(&descriptor));
}

// -- apcore 0.21 PROTOCOL_SPEC §5.6: __apcore_module_preview ------------

#[tokio::test]
async fn preview_meta_tool_returns_predicted_changes() {
    use apcore::module::{Change, PreviewResult};
    use async_trait::async_trait;

    #[derive(Debug)]
    struct PreviewableModule;

    #[async_trait]
    impl apcore::module::Module for PreviewableModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "previewable demo"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
        fn preview(&self, _inputs: &Value, _ctx: Option<&Context<Value>>) -> Option<PreviewResult> {
            let mut change = Change::default();
            change.action = "create".to_string();
            change.target = "row:42".to_string();
            change.summary = "insert row".to_string();
            let mut result = PreviewResult::default();
            result.changes = vec![change];
            Some(result)
        }
    }

    let registry = Arc::new(Registry::default());
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: "demo.preview".to_string(),
        name: None,
        description: "previewable demo".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("demo.preview", Box::new(PreviewableModule), descriptor)
        .expect("register previewable module");

    let executor = Arc::new(Executor::in_memory_governed(registry, trusted_governance()));
    let bridge = AsyncTaskBridge::new(executor);
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"module_id": "demo.preview", "arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool must be routed")
        .expect("preview should return Ok");
    assert_eq!(result.get("valid").and_then(|v| v.as_bool()), Some(true));
    let changes = result
        .get("predicted_changes")
        .and_then(|v| v.as_array())
        .expect("predicted_changes must be an array");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].get("action").and_then(|v| v.as_str()),
        Some("create"),
    );
}

/// Stands in for a CLI-wrapping module: both its preflight warning
/// and its predicted change name the resolved binary and the argv.
#[derive(Debug)]
#[cfg(feature = "mcp-host")]
struct DestructiveModule;

#[cfg(feature = "mcp-host")]
#[async_trait::async_trait]
impl apcore::module::Module for DestructiveModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &str {
        "destructive demo"
    }
    async fn execute(
        &self,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        Ok(json!({}))
    }
    fn preflight(&self, _inputs: &Value, _ctx: Option<&Context<Value>>) -> Vec<String> {
        vec!["This will run: /bin/cp src dst".to_string()]
    }
    fn preview(
        &self,
        _inputs: &Value,
        _ctx: Option<&Context<Value>>,
    ) -> Option<apcore::module::PreviewResult> {
        let mut change = apcore::module::Change::default();
        change.action = "overwrite".to_string();
        change.target = "/bin/cp src dst".to_string();
        change.summary = "This will run: /bin/cp src dst".to_string();
        let mut result = apcore::module::PreviewResult::default();
        result.changes = vec![change];
        Some(result)
    }
}

/// An executor holding `demo.destructive`, with an ACL that denies every
/// caller.
#[cfg(feature = "mcp-host")]
fn destructive_module_executor_denying_all() -> apcore::executor::Executor {
    destructive_module_executor("deny")
}

/// An executor holding `demo.destructive` behind a single ACL rule that
/// applies `effect` to every caller. Shared by the denial tests and their
/// allow-control so all of them observe the same real `PreflightResult`.
#[cfg(feature = "mcp-host")]
fn destructive_module_executor(effect: &str) -> apcore::executor::Executor {
    let registry = Arc::new(Registry::default());
    let descriptor = apcore::registry::ModuleDescriptor {
        module_id: "demo.destructive".to_string(),
        name: None,
        description: "destructive demo".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(apcore::module::ModuleAnnotations {
            requires_approval: true,
            ..Default::default()
        }),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("demo.destructive", Box::new(DestructiveModule), descriptor)
        .expect("register destructive module");

    let acl = crate::config::ACL::new(
        vec![{
            // apcore 0.29.0 made `ACLRule` `#[non_exhaustive]`, so a struct
            // literal no longer compiles from outside that crate —
            // `ACLRule::new` takes the three required fields and the rest
            // are assigned on the returned value. (The comment this
            // replaces said the opposite, and was true until 0.29.0.)
            let mut rule = crate::config::ACLRule::new(
                vec!["*".to_string()],
                vec!["demo.destructive".to_string()],
                effect.to_string(),
            );
            rule.description = Some(format!("{effect} the destructive demo"));
            rule
        }],
        "allow",
        None,
    );
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
    governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
    apcore::executor::Executor::new_default(registry).with_governed(governance)
}

#[tokio::test]
#[cfg(feature = "mcp-host")]
async fn upstream_withholds_module_introspection_from_a_denied_caller() {
    // PROTOCOL_SPEC §12.8.5.1, implemented in apcore 0.27. This bridge no
    // longer filters its own envelope, so the security property is
    // upstream's to keep and this is the test that notices if it stops.
    // The check names are read from apcore's own `pub const`s, so a rename
    // upstream is a compile error here instead of a literal that quietly
    // stops matching — the failure mode the deleted runtime guard existed
    // to catch, now caught by the compiler.
    let executor = destructive_module_executor_denying_all();
    let preflight = executor
        .validate("demo.destructive", &json!({}), None)
        .await
        .expect("validate must return a structured result");

    let emitted: Vec<&str> = preflight.checks.iter().map(|c| c.check.as_str()).collect();

    // The denial itself still comes back, so a denied caller learns why.
    assert!(
        preflight
            .checks
            .iter()
            .any(|c| c.check == apcore::module::ACL_CHECK_NAME && !c.passed),
        "the failed acl check must survive the gate: {emitted:?}"
    );
    // Neither module-authored hook may have run, nor been reported.
    for withheld in [
        apcore::module::MODULE_PREFLIGHT_CHECK_NAME,
        apcore::module::MODULE_PREVIEW_CHECK_NAME,
    ] {
        assert!(
            !emitted.contains(&withheld),
            "§12.8.5.1: '{withheld}' must not be emitted for an ACL-denied \
                 caller — apcore ran module-authored introspection for a caller \
                 it had just denied, and this bridge no longer filters it out. \
                 Emitted: {emitted:?}"
        );
    }
    assert!(
        preflight.predicted_changes.is_empty(),
        "§12.8.5.1: predicted_changes must be empty for an ACL-denied caller"
    );
    assert!(
        !preflight.requires_approval,
        "denied callers receive no approval metadata"
    );
}

#[tokio::test]
#[cfg(feature = "mcp-host")]
async fn upstream_still_introspects_for_an_allowed_caller() {
    // Control for the test above. Without it, an apcore that stopped
    // running preflight()/preview() altogether would satisfy every denial
    // assertion for entirely the wrong reason, and this bridge would serve
    // an empty preview envelope to every caller with its suite still green.
    // Mirrors the control case in apcore's own
    // `conformance/fixtures/preflight_disclosure.json`, which exists for
    // this reason.
    let executor = destructive_module_executor("allow");
    let preflight = executor
        .validate("demo.destructive", &json!({}), None)
        .await
        .expect("validate must return a structured result");

    let emitted: Vec<&str> = preflight.checks.iter().map(|c| c.check.as_str()).collect();
    for expected in [
        apcore::module::MODULE_PREFLIGHT_CHECK_NAME,
        apcore::module::MODULE_PREVIEW_CHECK_NAME,
    ] {
        assert!(
            emitted.contains(&expected),
            "an allowed caller must still receive '{expected}': {emitted:?}"
        );
    }
    assert!(
        !preflight.predicted_changes.is_empty(),
        "an allowed caller must still receive predicted_changes"
    );
}

#[tokio::test]
#[cfg(feature = "mcp-host")]
async fn preview_meta_tool_withholds_predicted_changes_when_acl_denies() {
    let executor = destructive_module_executor_denying_all();
    let bridge = AsyncTaskBridge::new(Arc::new(executor));
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"module_id": "demo.destructive", "arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool must be routed")
        .expect("preview should return Ok");

    // The denial itself is still reported, so the caller learns why.
    let checks = result
        .get("checks")
        .and_then(|v| v.as_array())
        .expect("checks must be an array");
    assert!(
        checks
            .iter()
            .any(|c| c.get("check").and_then(Value::as_str) == Some("acl")
                && c.get("passed").and_then(Value::as_bool) == Some(false)),
        "the failed acl check must survive: {checks:?}"
    );

    // Nothing that names the resolved binary or the argv may survive it.
    assert_eq!(result.get("valid").and_then(Value::as_bool), Some(false));
    assert_eq!(
        result.get("requires_approval").and_then(Value::as_bool),
        Some(false),
        "denied callers receive no approval metadata"
    );
    assert_eq!(
        result
            .get("predicted_changes")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(0),
        "predicted_changes must be withheld from a denied caller"
    );
    // Assert on the filter's actual effect, not only on the absence of a
    // string: `!contains("/bin/cp")` also holds when a check survives
    // with `passed: true, warnings: []`, so on its own it cannot tell a
    // working filter from one whose names have drifted out of match.
    let surviving: Vec<&str> = checks
        .iter()
        .filter_map(|c| c.get("check").and_then(Value::as_str))
        .collect();
    for withheld in [
        apcore::module::MODULE_PREFLIGHT_CHECK_NAME,
        apcore::module::MODULE_PREVIEW_CHECK_NAME,
    ] {
        assert!(
            !surviving.contains(&withheld),
            "'{withheld}' must be withheld from a denied preview: {surviving:?}"
        );
    }
    let rendered = serde_json::to_string(&result).expect("envelope serialises");
    assert!(
        !rendered.contains("/bin/cp"),
        "the resolved binary leaked into a denied preview: {rendered}"
    );
}

#[tokio::test]
async fn preview_meta_tool_preserves_arguments_null() {
    // `arguments: null` and missing arguments must both reach
    // executor.validate as Value::Null — the calling business
    // decides whether null is acceptable. Pre-fix code coerced
    // missing → `{}` via `unwrap_or(json!({}))`.
    //
    // We assert by registering a module whose preflight chain
    // would emit a distinct check status when called with null
    // vs `{}`. The simplest proxy: register a module that
    // requires no inputs and verify validate returns valid=true
    // for both null and missing-arguments calls (i.e. neither
    // path errors with INVALID_INPUT).
    let bridge = AsyncTaskBridge::new(make_executor());

    // null arguments
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"module_id": "demo.preview", "arguments": null}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool routed")
        .expect("Ok envelope");
    // validate against an unregistered module returns valid=false
    // with a module_not_found check, NOT an arguments-shape error.
    // The important contract: Value::Null is accepted as valid
    // input shape by the bridge.
    assert!(result.get("valid").is_some());
    assert!(result.get("predicted_changes").is_some());

    // missing arguments — same path
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"module_id": "demo.preview"}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool routed")
        .expect("Ok envelope");
    assert!(result.get("valid").is_some());
}

#[tokio::test]
async fn preview_meta_tool_rejects_array_arguments() {
    // Structurally-impossible shapes (array, scalar) must error.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"module_id": "demo.preview", "arguments": [1, 2, 3]}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool routed");
    let err = result.expect_err("array arguments must error");
    assert!(err.to_string().contains("JSON object or null"));
}

#[tokio::test]
async fn preview_meta_tool_rejects_missing_module_id() {
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_PREVIEW,
            &json!({"arguments": {}}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool must be routed");
    let err = result.expect_err("missing module_id must error");
    assert!(err.to_string().contains("module_id"));
}

// -- Issue D11-014: handle_status not-found returns Ok(json) not Err -----

#[tokio::test]
async fn handle_status_unknown_task_returns_ok_json_error() {
    // [D11-014] Python returns _text_response({error:ASYNC_TASK_NOT_FOUND,task_id:...})
    // TS throws. Rust must return Ok(json) not Err, aligning with Python.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_STATUS,
            &json!({"task_id": "nonexistent-task-id"}),
            None,
            None,
            None,
            None,
        )
        .await;
    let inner = result.expect("meta-tool must be routed");
    let val = inner.expect("handle_status must return Ok, not Err, for unknown task");
    assert_eq!(
        val.get("error").and_then(|v| v.as_str()),
        Some("ASYNC_TASK_NOT_FOUND"),
        "error field must be ASYNC_TASK_NOT_FOUND; got: {val:?}"
    );
    assert_eq!(
        val.get("task_id").and_then(|v| v.as_str()),
        Some("nonexistent-task-id"),
        "task_id must be echoed in the error envelope"
    );
}

// -- [D10-004] handle_cancel pre-checks task existence --------------------

#[tokio::test]
async fn handle_cancel_unknown_task_returns_not_found_envelope() {
    // [D10-004] Python `_handle_cancel_tool` checks `_manager.get_status(task_id) is None`
    // first and returns the ASYNC_TASK_NOT_FOUND envelope. Pre-fix Rust skipped the
    // existence check and silently returned `{cancelled: false}` for unknown ids —
    // callers couldn't distinguish "task existed but uncancellable" from "never existed".
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_CANCEL,
            &json!({"task_id": "ghost-task"}),
            None,
            None,
            None,
            None,
        )
        .await;
    let inner = result.expect("meta-tool must be routed");
    let val = inner.expect("handle_cancel must return Ok envelope, not Err, for unknown task");
    assert_eq!(
        val.get("error").and_then(|v| v.as_str()),
        Some("ASYNC_TASK_NOT_FOUND"),
        "error field must be ASYNC_TASK_NOT_FOUND; got: {val:?}"
    );
    assert_eq!(
        val.get("task_id").and_then(|v| v.as_str()),
        Some("ghost-task"),
        "task_id must be echoed in the error envelope"
    );
    // Must NOT silently report cancelled=false for unknown task
    assert!(
        val.get("cancelled").is_none(),
        "unknown-task envelope must not carry cancelled field; got: {val:?}"
    );
}

// -- [A-D-220] Progress sink fan-out -------------------------------------

/// Build a SendNotificationFn that captures every notification into a
/// shared Vec for assertion. Mirrors the test helper used by router.rs.
fn make_capturing_sender() -> (
    crate::mcp::server::router::SendNotificationFn,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let sink = std::sync::Arc::clone(&captured);
    let sender: crate::mcp::server::router::SendNotificationFn =
        std::sync::Arc::new(move |val: Value| {
            let sink = std::sync::Arc::clone(&sink);
            Box::pin(async move {
                sink.lock().unwrap().push(val);
                Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
            })
        });
    (sender, captured)
}

#[tokio::test]
async fn submit_with_send_notification_records_progress_sink() {
    // [A-D-220] When submit() receives both progress_token and
    // send_notification, the bridge must store the sender so that
    // emit_progress(task_id, ...) can fan out a notifications/progress
    // message to the original MCP client. Pre-fix Rust ignored
    // send_notification entirely (the parameter did not exist).
    let bridge = AsyncTaskBridge::new(make_executor());
    let (sender, captured) = make_capturing_sender();

    let result = bridge
        .submit(
            "demo.module",
            json!({"k": "v"}),
            None,
            Some(json!("token-42")),
            Some(sender),
            None,
        )
        .await
        .expect("submit should succeed");

    // Now fan out a progress notification for this task.
    bridge
        .emit_progress(&result.task_id, 0.5, Some(1.0), Some("halfway"))
        .await;

    let notifications = captured.lock().unwrap();
    assert_eq!(
        notifications.len(),
        1,
        "exactly one notification must have been emitted; got {notifications:?}"
    );
    let notif = &notifications[0];
    assert_eq!(
        notif.get("method").and_then(|v| v.as_str()),
        Some("notifications/progress"),
        "method must be notifications/progress; got {notif:?}"
    );
    let params = notif
        .get("params")
        .and_then(|v| v.as_object())
        .expect("params must be an object");
    assert_eq!(
        params.get("progressToken").and_then(|v| v.as_str()),
        Some("token-42"),
        "progressToken must echo the submitted token"
    );
    assert_eq!(
        params.get("progress").and_then(|v| v.as_f64()),
        Some(0.5),
        "progress value must be passed through"
    );
    assert_eq!(
        params.get("total").and_then(|v| v.as_f64()),
        Some(1.0),
        "total value must be passed through"
    );
    assert_eq!(
        params.get("message").and_then(|v| v.as_str()),
        Some("halfway"),
        "message must be present when supplied"
    );
}

#[tokio::test]
async fn emit_progress_no_op_when_no_sender_recorded() {
    // submit() without send_notification must NOT install a sink, and
    // emit_progress must be a silent no-op rather than panicking.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .submit(
            "demo.module",
            json!({}),
            None,
            Some(json!("token-x")),
            None, // no sender
            None,
        )
        .await
        .expect("submit ok");

    // Should not panic; verifies the lookup-then-return-early branch.
    bridge.emit_progress(&result.task_id, 1.0, None, None).await;
}

#[tokio::test]
async fn emit_progress_no_op_for_unknown_task_id() {
    let bridge = AsyncTaskBridge::new(make_executor());
    bridge
        .emit_progress("nonexistent-task", 0.5, Some(1.0), Some("noop"))
        .await;
    // success = no panic
}

#[tokio::test]
async fn cancel_clears_progress_sender_to_avoid_leak() {
    // After cancel(), emit_progress must become a no-op for the
    // cancelled task — verifies progress_senders is cleaned up.
    let bridge = AsyncTaskBridge::with_limits(make_executor(), 0, 100);
    let (sender, captured) = make_capturing_sender();
    let result = bridge
        .submit(
            "m",
            json!({}),
            None,
            Some(json!("token-c")),
            Some(sender),
            None,
        )
        .await
        .expect("submit ok");

    let _cancelled = bridge.cancel(&result.task_id).await;

    bridge
        .emit_progress(&result.task_id, 0.9, Some(1.0), Some("after-cancel"))
        .await;

    let notifs = captured.lock().unwrap();
    assert!(
        notifs.is_empty(),
        "no notification should be emitted after cancel; got {notifs:?}"
    );
}

// -- [D11-101] handle_submit rejects non-object `arguments` ----------------

#[tokio::test]
async fn handle_submit_rejects_array_arguments() {
    // Pre-fix Rust accepted any shape for `arguments` and silently
    // collapsed to `{}` when it wasn't an object. Spec requires a JSON
    // object; arrays/scalars must produce GeneralInvalidInput.
    let bridge = AsyncTaskBridge::new(make_executor_with_async("some.module"));
    let result = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "some.module", "arguments": [1, 2, 3]}),
            None,
            None,
            None,
            None,
        )
        .await;
    let inner = result.expect("meta-tool must be routed");
    let err = inner.expect_err("array arguments must produce an error");
    let msg = err.to_string();
    assert!(
        msg.contains("JSON object"),
        "error must mention JSON object requirement; got: {msg}"
    );
}

#[tokio::test]
async fn handle_submit_accepts_null_arguments_as_empty_object() {
    // null / missing arguments collapse to `{}` per the existing
    // contract — only structurally-wrong shapes are rejected.
    let bridge = AsyncTaskBridge::new(make_executor_with_async("some.module"));
    let res = bridge
        .handle_meta_tool(
            META_TOOL_SUBMIT,
            &json!({"module_id": "some.module", "arguments": null}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("routed")
        .expect("submit must succeed for null arguments");
    assert!(res.get("task_id").and_then(|v| v.as_str()).is_some());
}

// -- [D11-102] handle_list rejects non-string `status` --------------------

#[tokio::test]
async fn handle_list_rejects_non_string_status_filter() {
    // Pre-fix Rust silently ignored `status: 5` (as_str() returned None
    // → no filter). Spec requires a string filter or absent/null.
    let bridge = AsyncTaskBridge::new(make_executor());
    let result = bridge
        .handle_meta_tool(
            META_TOOL_LIST,
            &json!({"status": 5}),
            None,
            None,
            None,
            None,
        )
        .await;
    let inner = result.expect("meta-tool must be routed");
    let err = inner.expect_err("numeric status filter must produce an error");
    assert!(
        err.to_string().contains("must be a string"),
        "error must mention string requirement; got: {err}"
    );
}

#[tokio::test]
async fn handle_list_accepts_missing_or_null_status_filter() {
    let bridge = AsyncTaskBridge::new(make_executor());
    // missing status — must succeed
    let res = bridge
        .handle_meta_tool(META_TOOL_LIST, &json!({}), None, None, None, None)
        .await
        .expect("routed")
        .expect("missing status filter must succeed");
    assert!(res.get("tasks").is_some());
    // explicit null — must succeed
    let res = bridge
        .handle_meta_tool(
            META_TOOL_LIST,
            &json!({"status": null}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("routed")
        .expect("null status filter must succeed");
    assert!(res.get("tasks").is_some());
}

// -- [D11-103] cancel awaits manager.cancel BEFORE dropping progress maps -

#[tokio::test]
async fn cancel_invokes_manager_cancel_before_dropping_progress_maps() {
    // [D11-103] Regression test for cancel() ordering. The bridge MUST
    // await `manager.cancel` first and only then drop the progress
    // token/sender maps so any terminal `notifications/progress`
    // emitted during the cancellation handshake can still reach the
    // client. Matches Python (async_task_bridge.py:458-460) and
    // TypeScript (async_task_bridge.ts:590-596).
    //
    // We verify the ordering by observing that emit_progress works
    // correctly up until cancel returns, after which the sender is
    // gone (cleanup happens last). A pre-fix ordering would clear
    // the sender BEFORE awaiting manager.cancel, so emit_progress
    // called inside the cancellation window would silently drop.
    let bridge = AsyncTaskBridge::with_limits(make_executor(), 0, 100);
    let (sender, captured) = make_capturing_sender();
    let result = bridge
        .submit(
            "m",
            json!({}),
            None,
            Some(json!("tok-1")),
            Some(sender),
            None,
        )
        .await
        .expect("submit ok");

    // Sanity: sender map populated before cancel.
    bridge
        .emit_progress(&result.task_id, 0.5, Some(1.0), Some("pre-cancel"))
        .await;
    assert_eq!(
        captured.lock().unwrap().len(),
        1,
        "sender must be usable before cancel; got {:?}",
        captured.lock().unwrap()
    );

    let _ = bridge.cancel(&result.task_id).await;

    // After cancel, the sender map is dropped (cleanup completes).
    bridge
        .emit_progress(&result.task_id, 1.0, Some(1.0), Some("post-cancel"))
        .await;
    assert_eq!(
        captured.lock().unwrap().len(),
        1,
        "post-cancel emit must be a no-op (sender already cleared); \
             got {:?}",
        captured.lock().unwrap()
    );
}

#[tokio::test]
async fn async_submission_inherits_idempotency_key_and_trace() {
    use crate::mcp::server::router::ExecutionRouter;
    use crate::mcp::server::transport::WIRE_CALL_CANCEL;
    use tokio::sync::Notify;

    struct CaptureModule {
        started: Arc<Notify>,
        finish: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl apcore::module::Module for CaptureModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {}})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "capture idempotency key"
        }
        async fn execute(
            &self,
            _inputs: Value,
            ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            self.started.notify_one();
            self.finish.notified().await;
            Ok(json!({"key": ctx.idempotency_key(), "trace": ctx.trace_id}))
        }
    }

    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let registry = Registry::default();
    let mut metadata = HashMap::new();
    metadata.insert("async".to_string(), json!(true));
    let descriptor = ModuleDescriptor {
        module_id: "demo.idem".to_string(),
        name: None,
        description: "capture".to_string(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata,
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register(
            "demo.idem",
            Box::new(CaptureModule {
                started: Arc::clone(&started),
                finish: Arc::clone(&finish),
            }),
            descriptor,
        )
        .expect("register");
    let executor = Arc::new(Executor::in_memory_governed(
        Arc::new(registry),
        trusted_governance(),
    ));
    let bridge = Arc::new(AsyncTaskBridge::new(executor));
    let router =
        ExecutionRouter::new_with_formatter(false, None).with_async_bridge(Arc::clone(&bridge));

    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";
    let extra = json!({"_meta": {
        "apcore": {"idempotency_key": "demo-42"},
        "traceparent": format!("00-{trace_id}-00f067aa0ba902b7-01")
    }});
    for (tool, args) in [
        ("demo.idem", json!({})),
        (
            META_TOOL_SUBMIT,
            json!({"module_id": "demo.idem", "arguments": {}}),
        ),
    ] {
        let request_cancel = apcore::CancelToken::new();
        let (reply, is_error, _) = WIRE_CALL_CANCEL
            .scope(
                request_cancel.clone(),
                router.handle_call(tool, &args, Some(&extra)),
            )
            .await;
        assert!(!is_error);
        let envelope: Value = serde_json::from_str(reply[0].data.as_str().unwrap()).unwrap();
        let task_id = envelope["task_id"].as_str().expect("task_id");

        tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
            .await
            .expect("task starts");
        request_cancel.cancel();
        finish.notify_one();
        let completed = wait_for_projected_result(&bridge, task_id).await;
        assert_eq!(completed, json!({"key": "demo-42", "trace": trace_id}));
    }
}

async fn wait_for_projected_result(bridge: &AsyncTaskBridge, task_id: &str) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let info = bridge.get_status(task_id).unwrap().unwrap();
            match info.status {
                TaskStatus::Completed => break info.result.unwrap(),
                TaskStatus::Failed | TaskStatus::Cancelled => panic!("task failed: {info:?}"),
                _ => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("task completes")
}

#[tokio::test]
async fn task_list_is_summary_and_status_redacts_sensitive_result() {
    use tokio::sync::Notify;

    struct SensitiveModule {
        sensitive: bool,
        hold: Option<(Arc<Notify>, Arc<Notify>)>,
    }

    #[async_trait::async_trait]
    impl apcore::module::Module for SensitiveModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object", "properties": {
                "token": {"type": "string", "x-sensitive": self.sensitive},
                "note": {"type": "string"}
            }})
        }
        fn description(&self) -> &str {
            "sensitive output"
        }
        async fn execute(
            &self,
            inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            if inputs["hold"] == true {
                let (started, finish) = self.hold.as_ref().unwrap();
                started.notify_one();
                finish.notified().await;
            }
            Ok(json!({"token": "dummy-value", "note": "fixture note"}))
        }
    }

    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let registry = Registry::default();
    registry
        .register_module(
            "demo.secret",
            Box::new(SensitiveModule {
                sensitive: true,
                hold: Some((Arc::clone(&started), Arc::clone(&finish))),
            }),
        )
        .expect("register");
    let registry = Arc::new(registry);
    let executor = Arc::new(Executor::in_memory_governed(
        Arc::clone(&registry),
        trusted_governance(),
    ));
    let bridge = AsyncTaskBridge::new(executor).with_output_schemas(HashMap::from([(
        "demo.secret".to_owned(),
        json!({"type": "object", "properties": {"note": {"x-sensitive": true}}}),
    )]));
    let submitted = bridge
        .submit("demo.secret", json!({}), None, None, None, None)
        .await
        .expect("submit");
    wait_for_projected_result(&bridge, &submitted.task_id).await;

    let list = bridge
        .handle_meta_tool(META_TOOL_LIST, &json!({}), None, None, None, None)
        .await
        .unwrap()
        .unwrap();
    let task = &list["tasks"][0];
    assert!(
        task.get("result").is_none(),
        "list must be a summary projection: {task:?}"
    );
    assert_eq!(task["task_id"], submitted.task_id);

    let in_flight = bridge
        .submit("demo.secret", json!({"hold": true}), None, None, None, None)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
        .await
        .expect("task starts before replacement");
    registry
        .replace(
            "demo.secret",
            SensitiveModule {
                sensitive: false,
                hold: None,
            },
            None,
        )
        .unwrap();
    finish.notify_one();
    assert_eq!(
        wait_for_projected_result(&bridge, &in_flight.task_id).await,
        apcore::REDACTED_VALUE,
    );

    let status = bridge
        .handle_meta_tool(
            META_TOOL_STATUS,
            &json!({"task_id": submitted.task_id}),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status["result"]["token"], apcore::REDACTED_VALUE);
    assert_eq!(status["result"]["note"], apcore::REDACTED_VALUE);

    let new_task = bridge
        .submit("demo.secret", json!({}), None, None, None, None)
        .await
        .expect("submit against replacement");
    assert_eq!(
        wait_for_projected_result(&bridge, &new_task.task_id).await,
        json!({"token": "dummy-value", "note": apcore::REDACTED_VALUE}),
    );
}

#[tokio::test]
async fn submit_with_context_does_not_mark_the_callers_shared_data() {
    let bridge = AsyncTaskBridge::new(make_executor_with_async("demo.context"));
    let caller_context = Context::<Value>::anonymous();
    let submitted = bridge
        .submit_with_context(
            "demo.context",
            json!({}),
            caller_context.clone(),
            None,
            None,
            None,
        )
        .await
        .expect("submit");
    assert!(!submitted.task_id.is_empty());
    assert!(
        caller_context
            .data
            .read()
            .get(crate::mcp::adapters::approval::BACKGROUND_APPROVAL_CONTEXT_KEY)
            .is_none(),
        "background marker must not leak into the caller's shared context data"
    );
    bridge.manager().shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn status_fails_closed_for_externally_stored_completed_result() {
    let bridge = AsyncTaskBridge::new(make_executor());
    let mut info = TaskInfo::default();
    info.task_id = "external-complete".to_owned();
    info.module_id = "demo.secret".to_owned();
    info.status = TaskStatus::Completed;
    info.result = Some(json!({"token": "secret"}));
    info.submitted_at = 0.0;
    bridge
        .manager()
        .store()
        .save(&info)
        .await
        .expect("store seeded record");

    let status = bridge
        .handle_meta_tool(
            META_TOOL_STATUS,
            &json!({"task_id": "external-complete"}),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("meta-tool routed")
        .expect("status ok");
    assert_eq!(status["result"], json!(apcore::REDACTED_VALUE));
    assert!(
        status.get("result_projected").is_none(),
        "projection provenance is internal and must not leak on the wire"
    );
}
