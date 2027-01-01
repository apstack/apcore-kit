//! End-to-end HTTP integration tests for the A2A 1.0 server.
//!
//! Drives the assembled axum `Router` via `tower::ServiceExt::oneshot` — no
//! network sockets — exercising JSON-RPC dispatch, the Agent Card endpoint, and
//! task execution against a real apcore `Registry` holding an echo module.

use crate::build_fixture_a2a_app as build_app;
use std::sync::Arc;
use std::time::Duration;

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{ChunkStream, Module, StreamingModule};
use apcore::registry::registry::Registry;
use apcore::{
    AllowAllAuthorizer, AuditAck, AuditFailurePolicy, AuditPhase, AuditRecord, AuditSink, Executor,
    GovernedConfig, InMemoryAuditSink,
};
use apcore_kit::a2a::{APCoreA2AConfig, BackendSource};
use apcore_kit::config::{ACLAuthorizer, ACL};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct StallingStream {
    chunks: usize,
    started: Arc<tokio::sync::Notify>,
    closed: Arc<tokio::sync::Notify>,
}

struct NotifyOnDrop(Arc<tokio::sync::Notify>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait]
impl Module for StallingStream {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn description(&self) -> &str {
        "Yields a chosen number of chunks and then stalls"
    }

    fn annotations(&self) -> apcore::ModuleAnnotations {
        apcore::ModuleAnnotations {
            streaming: true,
            ..Default::default()
        }
    }

    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        panic!("the native streaming module must not run execute")
    }

    fn as_streaming(&self) -> Option<&dyn StreamingModule> {
        Some(self)
    }
}

impl StreamingModule for StallingStream {
    fn stream_typed(&self, _: Value, _: &Context<Value>) -> ChunkStream {
        let chunks = self.chunks;
        let started = self.started.clone();
        let closed = self.closed.clone();
        Box::pin(async_stream::stream! {
            let _closed = NotifyOnDrop(closed);
            started.notify_one();
            for index in 0..chunks {
                yield Ok(json!({ "chunk": index }));
            }
            std::future::pending::<()>().await;
        })
    }
}

async fn stalling_server(
    chunks: usize,
    timeout_secs: u64,
    governance: Option<GovernedConfig>,
) -> (
    axum::Router,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
) {
    let started = Arc::new(tokio::sync::Notify::new());
    let closed = Arc::new(tokio::sync::Notify::new());
    let registry = Registry::new();
    registry
        .register_module(
            "test.stall",
            Box::new(StallingStream {
                chunks,
                started: started.clone(),
                closed: closed.clone(),
            }),
        )
        .expect("register stalling stream");
    let config = APCoreA2AConfig {
        execution_timeout: timeout_secs,
        governance: governance.or_else(|| Some(crate::remote_a2a_governance())),
        ..Default::default()
    };
    let (router, _) = build_app(BackendSource::Registry(Arc::new(registry)), config)
        .await
        .unwrap();
    (router, started, closed)
}

async fn open_stalling_stream(router: axum::Router) -> (String, axum::body::BodyDataStream) {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "message/stream",
                "params": {
                    "message": {"messageId": "stall", "role": "ROLE_USER", "parts": [{"data": {}}]},
                    "metadata": {"skillId": "test.stall"}
                }
            })
            .to_string(),
        ))
        .unwrap();
    let response = router.oneshot(req).await.unwrap();
    let mut stream = response.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let event = sse_frame(&first);
    let id = event["statusUpdate"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    (id, stream)
}

fn sse_frame(bytes: &[u8]) -> Value {
    let text = std::str::from_utf8(bytes).unwrap();
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("data:"))
        .unwrap();
    serde_json::from_str::<Value>(line.trim()).unwrap()["result"].clone()
}

async fn remaining_stream_events(mut stream: axum::body::BodyDataStream) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut events = Vec::new();
        while let Some(bytes) = stream.next().await {
            events.push(sse_frame(&bytes.unwrap()));
        }
        events
    })
    .await
    .expect("stream must terminate")
}

#[tokio::test]
async fn stalled_stream_timeout_persists_despite_sse_backpressure() {
    let (router, started, closed) = stalling_server(1000, 1, None).await;
    let (id, stream) = open_stalling_stream(router.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();

    // Leave the response body unread. The module will fill both bounded queues.
    // tasks/get must observe FAILED by the deadline even though SSE cannot drain.
    let task = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (_, task) = post_rpc(
                router.clone(),
                json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": id}
                }),
            )
            .await;
            if task["result"]["status"]["state"] == "TASK_STATE_FAILED" {
                break task;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timeout state must be visible without draining the SSE body");
    assert_eq!(
        task["result"]["status"]["message"]["parts"][0]["text"],
        "Execution timed out"
    );
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .unwrap();
    let events = remaining_stream_events(stream).await;
    let terminal: Vec<_> = events
        .iter()
        .filter_map(|event| event["statusUpdate"]["status"]["state"].as_str())
        .filter(|state| *state != "TASK_STATE_WORKING")
        .collect();
    assert_eq!(terminal, ["TASK_STATE_FAILED"]);
    assert_eq!(
        events.last().unwrap()["statusUpdate"]["status"]["state"],
        "TASK_STATE_FAILED"
    );
    assert!(events
        .iter()
        .all(|event| event["artifactUpdate"]["lastChunk"] != true));
}

#[tokio::test]
async fn disconnected_stalled_stream_drops_the_producer_before_deadline() {
    let (router, started, closed) = stalling_server(0, 30, None).await;
    let (id, stream) = open_stalling_stream(router.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .expect("disconnect must drop the producer promptly");

    let (_, task) = post_rpc(
        router,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": id}
        }),
    )
    .await;
    assert_eq!(task["result"]["status"]["state"], "TASK_STATE_CANCELED");
}

#[tokio::test]
async fn stalled_stream_timeout_terminates_before_or_after_first_artifact() {
    for chunk_count in [0, 1] {
        let (router, _, closed) = stalling_server(chunk_count, 1, None).await;
        let (id, stream) = open_stalling_stream(router.clone()).await;
        let events = remaining_stream_events(stream).await;
        tokio::time::timeout(Duration::from_secs(2), closed.notified())
            .await
            .expect("timed out producer must be dropped");
        let artifacts: Vec<_> = events
            .iter()
            .filter_map(|event| event.get("artifactUpdate"))
            .collect();
        assert_eq!(artifacts.len(), chunk_count);
        assert!(artifacts.iter().all(|event| event["lastChunk"] == false));
        assert_eq!(
            events.last().unwrap()["statusUpdate"]["status"]["state"],
            "TASK_STATE_FAILED"
        );
        let (_, task) = post_rpc(
            router,
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": id}
            }),
        )
        .await;
        assert_eq!(task["result"]["status"]["state"], "TASK_STATE_FAILED");
    }
}

#[tokio::test]
async fn client_cancel_persists_one_terminal_before_a_stalled_stream_deadline() {
    let (router, started, closed) = stalling_server(0, 30, None).await;
    let (id, stream) = open_stalling_stream(router.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    let (_, canceled) = post_rpc(
        router.clone(),
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tasks/cancel", "params": {"id": id}
        }),
    )
    .await;
    assert_eq!(canceled["result"]["status"]["state"], "TASK_STATE_CANCELED");
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .unwrap();

    let events = remaining_stream_events(stream).await;
    let statuses: Vec<_> = events
        .iter()
        .filter_map(|event| event["statusUpdate"]["status"]["state"].as_str())
        .collect();
    assert_eq!(statuses, ["TASK_STATE_WORKING", "TASK_STATE_CANCELED"]);
    assert_eq!(
        events.last().unwrap()["statusUpdate"]["status"],
        canceled["result"]["status"]
    );
    assert!(events
        .iter()
        .all(|event| event.get("artifactUpdate").is_none()));
    let (_, task) = post_rpc(
        router,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tasks/get", "params": {"id": id}
        }),
    )
    .await;
    assert_eq!(task["result"]["status"], canceled["result"]["status"]);
}

#[tokio::test]
async fn canceled_a2a_stream_persists_the_settled_outcome_audit_failure() {
    let mut governance = crate::remote_a2a_governance();
    governance.audit_sink = Some(Arc::new(RejectPhase(AuditPhase::Outcome)));
    let (router, started, _) = stalling_server(0, 30, Some(governance)).await;
    let (id, stream) = open_stalling_stream(router.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();

    let (_, canceled) = tokio::time::timeout(
        Duration::from_secs(2),
        post_rpc(
            router.clone(),
            json!({"jsonrpc":"2.0","id":2,"method":"tasks/cancel","params":{"id":id}}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(canceled["result"]["status"]["state"], "TASK_STATE_CANCELED");
    let metadata = &canceled["result"]["metadata"];
    let recovery = &metadata["apcore"]["recovery"];
    assert_eq!(recovery["error_code"], "AUDIT_POST_COMMIT_FAILED");
    assert_eq!(recovery["audit_status"], "post_commit_failed");
    assert_eq!(recovery["execution_state"], "unknown");
    assert!(recovery["executed"].is_null(), "{recovery}");
    assert_eq!(recovery["module_outcome"], "cancelled");
    assert_eq!(recovery["retryable"], false);

    let events = remaining_stream_events(stream).await;
    assert_eq!(
        events.last().unwrap()["statusUpdate"]["metadata"],
        *metadata
    );
    let (_, task) = post_rpc(
        router,
        json!({"jsonrpc":"2.0","id":3,"method":"tasks/get","params":{"id":id}}),
    )
    .await;
    assert_eq!(task["result"]["metadata"], *metadata);
}

/// Minimal echo module: returns its inputs unchanged.
struct EchoModule;

#[async_trait]
impl Module for EchoModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &str {
        "Echoes its inputs"
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(inputs)
    }
}

/// Module that refuses its input the way apcore's own input guards do.
struct GuardModule;

#[async_trait]
impl Module for GuardModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &str {
        "Always refuses its input"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Err(ModuleError::new(
            ErrorCode::GeneralInvalidInput,
            "Parameters '1' and 'l' cannot be used together",
        )
        .with_ai_guidance("send one or the other"))
    }
}

/// Module that fails with an internal error carrying sensitive text.
struct InternalFailModule;

#[async_trait]
impl Module for InternalFailModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &str {
        "Always fails internally"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "Database password: P@ssw0rd123",
        ))
    }
}

/// Module that stays in flight long enough for a concurrent `tasks/cancel`.
struct SlowModule;

#[async_trait]
impl Module for SlowModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &str {
        "Sleeps before returning"
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        Ok(inputs)
    }
}

/// A registry with the `test.echo`, `test.guard`, `test.internal` and
/// `test.slow` modules.
fn echo_registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry
        .register_module("test.echo", Box::new(EchoModule))
        .expect("register echo module");
    registry
        .register_module("test.guard", Box::new(GuardModule))
        .expect("register guard module");
    registry
        .register_module("test.internal", Box::new(InternalFailModule))
        .expect("register internal-fail module");
    registry
        .register_module("test.slow", Box::new(SlowModule))
        .expect("register slow module");
    Arc::new(registry)
}

async fn build() -> axum::Router {
    let (router, _card) = build_app(
        BackendSource::Registry(echo_registry()),
        crate::remote_a2a_config(),
    )
    .await
    .expect("build app");
    router
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn post_rpc(router: axum::Router, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_json(resp).await)
}

/// POST a `message/stream` request and collect the raw SSE `data:` frames.
async fn collect_sse_frames(router: axum::Router, body: Value) -> Vec<Value> {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    text.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .collect()
}

#[derive(Debug)]
struct RejectPhase(AuditPhase);

#[async_trait]
impl AuditSink for RejectPhase {
    async fn record(&self, record: AuditRecord) -> Result<AuditAck, ModuleError> {
        if record.phase == self.0 {
            Ok(AuditAck::rejected(record.audit_id, "test rejection"))
        } else {
            Ok(AuditAck::ok(record.audit_id))
        }
    }
}

#[derive(Debug)]
struct DelayedOutcomeRejection {
    outcomes: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl AuditSink for DelayedOutcomeRejection {
    async fn record(&self, record: AuditRecord) -> Result<AuditAck, ModuleError> {
        if record.phase == AuditPhase::Outcome {
            tokio::time::sleep(Duration::from_millis(1_250)).await;
            self.outcomes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(AuditAck::rejected(record.audit_id, "test rejection"))
        } else {
            Ok(AuditAck::ok(record.audit_id))
        }
    }
}

#[tokio::test]
async fn unary_deadline_preserves_the_settled_non_retryable_audit_result() {
    let outcomes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut governance = crate::remote_a2a_governance();
    governance.audit_sink = Some(Arc::new(DelayedOutcomeRejection {
        outcomes: outcomes.clone(),
    }));
    let config = APCoreA2AConfig {
        execution_timeout: 1,
        governance: Some(governance),
        ..Default::default()
    };
    let (app, _) = build_app(BackendSource::Registry(echo_registry()), config)
        .await
        .unwrap();
    let (_, task) = post_rpc(app, json!({
        "jsonrpc": "2.0", "id": "unary-audit", "method": "message/send",
        "params": {
            "message": {"messageId": "m1", "role": "ROLE_USER", "parts": [{"data": {"message": "once"}}]},
            "metadata": {"skillId": "test.echo"}
        }
    })).await;
    assert_eq!(outcomes.load(std::sync::atomic::Ordering::SeqCst), 1);
    let facts = &task["result"]["metadata"]["apcore"]["recovery"];
    assert_eq!(facts["error_code"], "AUDIT_POST_COMMIT_FAILED", "{task}");
    assert_eq!(facts["execution_state"], "executed");
    assert_eq!(facts["retryable"], false);
}

#[tokio::test]
async fn governed_a2a_projects_audit_recovery_to_tasks_and_streams() {
    for (phase, policy, status, code, executed) in [
        (
            AuditPhase::Intent,
            AuditFailurePolicy::FailClosed,
            "reservation_failed",
            Some("AUDIT_RESERVATION_FAILED"),
            false,
        ),
        (
            AuditPhase::Outcome,
            AuditFailurePolicy::FailClosed,
            "post_commit_failed",
            Some("AUDIT_POST_COMMIT_FAILED"),
            true,
        ),
        (
            AuditPhase::Outcome,
            AuditFailurePolicy::FailOpen,
            "dropped_fail_open",
            None,
            true,
        ),
    ] {
        let mut governance = crate::remote_a2a_governance();
        governance.audit_sink = Some(Arc::new(RejectPhase(phase)));
        governance.audit_failure_policy = policy;
        if policy == AuditFailurePolicy::FailOpen {
            governance.entry_scope = Some(apcore::entry::EntryScope {
                entry_id: "test-public-best-effort".to_string(),
                mode: apcore::entry::EntryAccessMode::Public,
                remote: true,
                multi_tenant: false,
                access_source: apcore::entry::EffectiveAccessSource::Public,
                audit_mode: apcore::entry::EffectiveAuditMode::BestEffort,
                allowed_targets: None,
                open_world_grants: Default::default(),
                policy_revision: String::new(),
                revocation_epoch: 0,
                partition_revocation_epochs: Default::default(),
                local_instance_scope_id: None,
            });
        }
        let built = build_app(
            BackendSource::Registry(echo_registry()),
            APCoreA2AConfig {
                governance: Some(governance),
                ..Default::default()
            },
        )
        .await;
        if policy == AuditFailurePolicy::FailOpen {
            assert!(
                matches!(built, Err(apcore_kit::a2a::APCoreA2AError::Config(message))
                if message.contains("Authorized or HostManaged"))
            );
            continue;
        }
        let (router, _) = built.unwrap();
        let mut request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "message/send",
            "params": {
                "message": {
                    "messageId": "echo", "role": "ROLE_USER",
                    "parts": [{"data": {"label": "draft"}}],
                    "metadata": {"idempotency_key": "echo-attempt"},
                },
                "metadata": {"skillId": "test.echo"}
            }
        });
        let (_, response) = post_rpc(router.clone(), request.clone()).await;
        let task = &response["result"];
        let key = if code.is_some() {
            "recovery"
        } else {
            "audit_diagnostic"
        };
        let check = |metadata: &Value| {
            let recovery = &metadata["apcore"][key];
            assert_eq!(recovery["audit_status"], status, "{metadata}");
            assert_eq!(recovery["executed"], executed);
            assert_eq!(
                recovery["execution_state"],
                if executed { "executed" } else { "not_executed" }
            );
            assert_eq!(recovery["retryable"], false);
            assert_eq!(recovery["error_code"].as_str(), code);
            assert!(recovery["audit_id"].is_string());
            assert!(recovery["attempt_id"].is_string());
            assert!(recovery["trace_id"].is_string());
            assert_eq!(recovery["idempotency_key"], "echo-attempt");
        };
        check(&task["metadata"]);
        if code.is_none() {
            assert_eq!(task["status"]["state"], "TASK_STATE_COMPLETED");
            assert_eq!(task["artifacts"][0]["parts"][0]["data"]["label"], "draft");
        }
        let (_, saved) = post_rpc(
            router.clone(),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": task["id"]},
            }),
        )
        .await;
        assert_eq!(saved["result"]["metadata"], task["metadata"]);

        request["method"] = json!("message/stream");
        let events = collect_sse_frames(router, request).await;
        check(&events.last().unwrap()["result"]["statusUpdate"]["metadata"]);
    }
}

/// Collect a stream's A2A events, unwrapping each frame's JSON-RPC envelope.
async fn collect_sse(router: axum::Router, body: Value) -> Vec<Value> {
    collect_sse_frames(router, body)
        .await
        .into_iter()
        .map(|frame| frame["result"].clone())
        .collect()
}

#[tokio::test]
async fn agent_card_is_a2a_1_0_shape() {
    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let resp = build().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let card = body_json(resp).await;

    // A2A 1.0: supportedInterfaces (not top-level url), 1.0 capabilities.
    assert_eq!(
        card["supportedInterfaces"][0]["protocolVersion"],
        json!("1.0")
    );
    assert_eq!(
        card["supportedInterfaces"][0]["protocolBinding"],
        json!("JSONRPC")
    );
    assert!(card["capabilities"]["extensions"].is_array());
    assert!(card["capabilities"].get("stateTransitionHistory").is_none());
    assert!(card.get("url").is_none());
    // Skill present with 1.0 securityRequirements.
    assert_eq!(card["skills"][0]["id"], json!("test.echo"));
    assert!(card["skills"][0]["securityRequirements"].is_array());
}

#[tokio::test]
async fn agent_card_version_tracks_crate_version() {
    // The card's default version comes from `apcore_kit::a2a::VERSION`, which is
    // derived from Cargo.toml. A hand-maintained literal silently drifts and
    // makes the served card advertise a release the binary is not.
    assert_eq!(apcore_kit::a2a::VERSION, env!("CARGO_PKG_VERSION"));

    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let resp = build().await.oneshot(req).await.unwrap();
    let card = body_json(resp).await;
    assert_eq!(card["version"], json!(env!("CARGO_PKG_VERSION")));
}

fn governed_executor(registry: Arc<Registry>, acl: ACL) -> Executor {
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(acl)));
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    Executor::in_memory_governed(registry, governance)
}

fn governed_acl_executor(registry: Arc<Registry>, acl: ACL) -> Arc<Executor> {
    Arc::new(governed_executor(registry, acl))
}

fn governed_acl_entry(registry: Arc<Registry>, acl: ACL) -> Arc<apcore::entry::BoundEntry> {
    crate::fixture_remote_entry(registry.clone(), governed_executor(registry, acl))
}

#[test]
fn public_a2a_factory_requires_a_remote_bound_entry_even_with_authentication() {
    let registry = echo_registry();
    let executor = governed_acl_executor(registry.clone(), allow_all_acl("*", "allow"));
    let agent = apcore_kit::a2a::ApCoreAgentExecutor::new(
        executor,
        apcore_kit::a2a::PartConverter::new(apcore_kit::a2a::SchemaConverter::new()),
        1,
    );
    let options = apcore_kit::a2a::CreateOptions::new(
        Arc::new(agent),
        "test",
        "test",
        "0.3",
        "http://localhost",
    )
    .with_auth(Arc::new(TestAuth));
    assert!(matches!(
        apcore_kit::a2a::A2AServerFactory::new().create(&registry, options),
        Err(apcore_kit::a2a::APCoreA2AError::Config(message)) if message.contains("remote BoundEntry")
    ));
}

#[tokio::test]
async fn building_a2a_preserves_the_supplied_executors_middleware() {
    let registry = echo_registry();
    let executor = governed_executor(registry.clone(), allow_all_acl("*", "allow"));
    let entry = crate::fixture_remote_entry(registry, executor);
    let executor = entry.executor();
    let initial_state = executor.governance_state();
    for _ in 0..2 {
        let (_router, _card) = build_app(
            BackendSource::BoundEntry(entry.clone()),
            APCoreA2AConfig::default(),
        )
        .await
        .expect("build a router around the supplied executor");
        assert_eq!(executor.governance_state(), initial_state);
    }
}

#[tokio::test]
async fn agent_card_advertises_only_acl_allowed_skills() {
    // The ACL gated the call but not the advertisement, so a deny-all-but-one
    // ACL still listed every module.
    use apcore_kit::config::ACLRule;

    let acl = ACL::new(
        vec![ACLRule::new(
            vec!["*".into()],
            vec!["test.echo".into()],
            "allow",
        )],
        "deny",
        None,
    );
    let (router, _card) = build_app(
        BackendSource::BoundEntry(governed_acl_entry(echo_registry(), acl)),
        APCoreA2AConfig::default(),
    )
    .await
    .expect("build app");

    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let card = body_json(router.oneshot(req).await.unwrap()).await;

    let ids: Vec<&str> = card["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["test.echo"],
        "only the ACL-allowed skill may be advertised"
    );
}

#[tokio::test]
async fn agent_card_filters_through_a_governed_authorizer_only() {
    // No Kit ACL and no concrete Core ACL: the card must still reflect the
    // governed `Authorizer`, hiding denied and approval-gated skills from the
    // anonymous public card.
    use apcore::authorizer::{
        AccessDecision, AuthorizationRequest, Authorizer, VisibilityDecision, VisibilityHint,
    };
    use apcore::registry::ModuleDescriptor;

    #[derive(Debug)]
    struct CardAuthorizer;

    #[async_trait]
    impl Authorizer for CardAuthorizer {
        async fn authorize(
            &self,
            request: &AuthorizationRequest,
        ) -> Result<AccessDecision, ModuleError> {
            Ok(match request.module_id.as_str() {
                "test.guard" if request.context.identity.is_none() => {
                    AccessDecision::deny("anonymous caller")
                }
                "test.slow" => {
                    AccessDecision::new(apcore::authorizer::DecisionVerdict::RequireApproval)
                }
                _ => AccessDecision::allow(),
            })
        }

        fn check_visibility(
            &self,
            module_id: &str,
            _descriptor: &ModuleDescriptor,
            context: &Context<Value>,
        ) -> Result<VisibilityDecision, ModuleError> {
            Ok(match module_id {
                "test.guard" if context.identity.is_none() => {
                    VisibilityDecision::denied("anonymous caller")
                }
                "test.slow" => VisibilityDecision::new(true, VisibilityHint::RequiresApproval),
                _ => VisibilityDecision::new(true, VisibilityHint::Allowed),
            })
        }
    }

    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(CardAuthorizer));
    governed.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let registry = echo_registry();
    let executor = Executor::in_memory_governed(registry.clone(), governed);

    let (router, _card) = build_app(
        BackendSource::BoundEntry(crate::fixture_remote_entry(registry, executor)),
        APCoreA2AConfig::default(),
    )
    .await
    .expect("build app");

    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let card = body_json(router.oneshot(req).await.unwrap()).await;

    let mut ids: Vec<&str> = card["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["test.echo", "test.internal"],
        "denied and approval-gated skills stay off the anonymous card"
    );
}

#[tokio::test]
async fn agent_card_is_unfiltered_when_no_acl_is_configured() {
    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let card = body_json(build().await.oneshot(req).await.unwrap()).await;
    assert_eq!(card["skills"].as_array().map(Vec::len), Some(4));
}

#[tokio::test]
async fn agent_json_alias_served() {
    let req = Request::builder()
        .uri("/.well-known/agent.json")
        .body(Body::empty())
        .unwrap();
    let resp = build().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn health_ok() {
    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = build().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["status"], json!("healthy"));
}

#[tokio::test]
async fn message_send_executes_and_completes() {
    let (status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/send",
            "params": {
                "message": {
                    "messageId": "m1",
                    "role": "ROLE_USER",
                    "parts": [{ "data": { "hello": "world" } }]
                },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_COMPLETED"));
    // Echo module returns its inputs as a data Part.
    assert_eq!(
        task["artifacts"][0]["parts"][0]["data"],
        json!({ "hello": "world" })
    );
}

/// Send a `message/send` for `skill_id` with an empty data Part.
async fn send_to(router: axum::Router, skill_id: &str) -> Value {
    let (_status, resp) = post_rpc(
        router,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": {} }] },
                "metadata": { "skillId": skill_id }
            }
        }),
    )
    .await;
    resp
}

/// Poll `ListTasks` until the task a concurrent `message/send` persisted as
/// SUBMITTED appears, and return its (server-generated) id.
async fn await_in_flight_task_id(router: axum::Router) -> String {
    for _ in 0..100 {
        let (_status, listed) = post_rpc(
            router.clone(),
            json!({ "jsonrpc": "2.0", "id": "list", "method": "ListTasks", "params": {} }),
        )
        .await;
        if let Some(id) = listed["result"]["tasks"][0]["id"].as_str() {
            return id.to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("in-flight task was never persisted");
}

/// Extract a task status message's text.
fn status_text(task: &Value) -> String {
    task["status"]["message"]["parts"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn failed_task_surfaces_caller_fixable_error_detail() {
    // A guard refusal must reach the caller intact: an agent that cannot tell a
    // bad argument from a crash cannot self-correct, which is the whole point of
    // the guard (srs FR-ERR-002 "correct their input without guessing").
    let resp = send_to(build().await, "test.guard").await;
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_FAILED"));
    let text = status_text(task);
    assert!(
        text.contains("'1' and 'l' cannot be used together"),
        "guard text missing from {text:?}"
    );
    assert!(
        text.contains("send one or the other"),
        "ai_guidance missing from {text:?}"
    );
}

#[tokio::test]
async fn failed_task_keeps_internal_errors_opaque() {
    // The counterpart guarantee: an internal error still collapses to the fixed
    // string, so no internal detail rides out on the status message.
    let resp = send_to(build().await, "test.internal").await;
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_FAILED"));
    let text = status_text(task);
    assert_eq!(text, "Internal server error");
    assert!(!text.contains("P@ssw0rd123"));
}

#[tokio::test]
async fn sse_frames_are_jsonrpc_responses_carrying_the_event() {
    // Each `data:` used to be a bare `{"statusUpdate":{...}}`, which an
    // off-the-shelf a2a-python / a2a-js client cannot parse.
    let frames = collect_sse_frames(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "req-7",
            "method": "message/stream",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": { "x": 1 } }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;

    assert!(!frames.is_empty());
    for frame in &frames {
        assert_eq!(frame["jsonrpc"], json!("2.0"));
        assert_eq!(frame["id"], json!("req-7"), "the request id is echoed");
        assert!(frame["result"].is_object(), "event lives under result");
    }
    // A2A 1.0 discriminates by the oneof wrapper key; `kind` and `final` were
    // removed and must not come back.
    let first = &frames[0]["result"];
    assert!(first.get("statusUpdate").is_some());
    assert!(first.get("kind").is_none());
    assert!(first["statusUpdate"].get("final").is_none());
}

#[tokio::test]
async fn message_stream_surfaces_caller_fixable_error_detail() {
    // The streaming path shares error_to_status, so it must classify identically.
    let events = collect_sse(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/stream",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": {} }] },
                "metadata": { "skillId": "test.guard" }
            }
        }),
    )
    .await;
    let terminal = events.last().expect("at least one event");
    let status = &terminal["statusUpdate"]["status"];
    assert_eq!(status["state"], json!("TASK_STATE_FAILED"));
    assert!(status["message"]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .contains("cannot be used together"));
}

#[tokio::test]
async fn sdk_conventional_lowercase_role_is_accepted() {
    // `"role": "user"` is what an SDK-conventional client sends. It used to be
    // rejected with -32602 "Missing or invalid parameter: message", naming the
    // wrong field entirely — the actual requirement was the protobuf enum name.
    let (_status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "user", "parts": [{ "data": { "a": 1 } }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;
    assert!(resp.get("error").is_none(), "unexpected error: {resp:?}");
    assert_eq!(
        resp["result"]["status"]["state"],
        json!("TASK_STATE_COMPLETED")
    );
}

#[tokio::test]
async fn unreadable_message_names_the_field_that_failed() {
    // An unusable role must not be reported as a missing `message`.
    let (_status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "wizard", "parts": [{ "data": {} }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32602));
    let message = resp["error"]["message"].as_str().unwrap();
    // The rejected value and the accepted ones, rather than a claim that the
    // whole `message` parameter was missing.
    assert!(message.contains("wizard"), "{message}");
    assert!(message.contains("ROLE_USER"), "{message}");
    assert!(!message.contains("Missing"), "{message}");
}

#[tokio::test]
async fn text_part_is_parsed_against_the_module_input_schema() {
    // The card advertises `application/json` as an input mode, but the module's
    // schema was never passed to the part converter, so a JSON TextPart arrived
    // as a bare string and only a DataPart ever worked.
    let (status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "message/send",
            "params": {
                "message": {
                    "messageId": "m1",
                    "role": "ROLE_USER",
                    "parts": [{ "text": "{\"hello\": \"world\"}" }]
                },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_COMPLETED"));
    // The echo module returns its inputs, so a parsed object comes back as a
    // data Part — not the raw string.
    assert_eq!(
        task["artifacts"][0]["parts"][0]["data"],
        json!({ "hello": "world" })
    );
}

#[tokio::test]
async fn text_part_that_is_not_json_fails_the_task_with_a_readable_reason() {
    let resp = {
        let (_status, resp) = post_rpc(
            build().await,
            json!({
                "jsonrpc": "2.0",
                "id": "1",
                "method": "message/send",
                "params": {
                    "message": {
                        "messageId": "m1",
                        "role": "ROLE_USER",
                        "parts": [{ "text": "not json at all" }]
                    },
                    "metadata": { "skillId": "test.echo" }
                }
            }),
        )
        .await;
        resp
    };
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_FAILED"));
    assert!(
        status_text(task).contains("not valid JSON"),
        "{}",
        status_text(task)
    );
}

#[tokio::test]
async fn message_send_missing_skill_id_yields_failed_task() {
    // A-D-303: a missing metadata.skillId now produces a FAILED task (matching
    // Python/TS and the unknown-skill path), not a JSON-RPC -32602 error.
    let (status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "2",
            "method": "message/send",
            "params": { "message": { "messageId": "m", "role": "ROLE_USER", "parts": [{ "text": "hi" }] } }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        resp.get("error").is_none(),
        "expected a task, not an error: {resp:?}"
    );
    let task = &resp["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_FAILED"));
    assert_eq!(
        task["status"]["message"]["parts"][0]["text"],
        json!("Missing required parameter: metadata.skillId")
    );
}

#[tokio::test]
async fn message_send_missing_message_is_invalid_params() {
    // A genuinely missing message envelope remains a protocol-level -32602 error
    // (no task context exists to fail) — distinct from missing skillId.
    let (_status, resp) = post_rpc(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "3",
            "method": "message/send",
            "params": { "metadata": { "skillId": "test.echo" } }
        }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32602));
}

#[tokio::test]
async fn message_stream_emits_terminal_last_chunk_marker() {
    // A-D-301: a successful stream emits a final artifactUpdate with lastChunk=true
    // (art-{taskId}, empty parts) before the terminal COMPLETED status.
    let events = collect_sse(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "s1",
            "method": "message/stream",
            "params": {
                "message": { "messageId": "m", "role": "ROLE_USER", "parts": [{ "data": { "x": 1 } }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;

    let last_chunk_idx = events
        .iter()
        .position(|e| e["artifactUpdate"]["lastChunk"] == json!(true));
    let completed_idx = events
        .iter()
        .position(|e| e["statusUpdate"]["status"]["state"] == json!("TASK_STATE_COMPLETED"));
    assert!(
        last_chunk_idx.is_some(),
        "expected a lastChunk=true artifactUpdate, got: {events:?}"
    );
    assert!(completed_idx.is_some(), "expected a COMPLETED statusUpdate");
    assert!(
        last_chunk_idx < completed_idx,
        "lastChunk marker must precede COMPLETED: {events:?}"
    );
    let marker = &events[last_chunk_idx.unwrap()]["artifactUpdate"];
    assert!(marker["artifact"]["artifactId"]
        .as_str()
        .unwrap()
        .starts_with("art-"));
    assert_eq!(marker["artifact"]["parts"], json!([]));
}

#[tokio::test]
async fn message_stream_missing_skill_id_yields_failed_task_events() {
    // A-D-303 (streaming): a streamed request with no skillId emits SUBMITTED then
    // a terminal FAILED status over SSE — not a JSON-RPC error.
    let events = collect_sse(
        build().await,
        json!({
            "jsonrpc": "2.0",
            "id": "s2",
            "method": "message/stream",
            "params": { "message": { "messageId": "m", "role": "ROLE_USER", "parts": [{ "text": "hi" }] } }
        }),
    )
    .await;
    let states: Vec<&str> = events
        .iter()
        .filter_map(|e| e["statusUpdate"]["status"]["state"].as_str())
        .collect();
    assert_eq!(states, vec!["TASK_STATE_SUBMITTED", "TASK_STATE_FAILED"]);
}

#[tokio::test]
async fn unknown_method_is_method_not_found() {
    let (_status, resp) = post_rpc(
        build().await,
        json!({ "jsonrpc": "2.0", "id": "3", "method": "does/not/exist", "params": {} }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32601));
}

/// POST a raw body (not necessarily valid JSON) to the JSON-RPC endpoint.
async fn post_raw(router: axum::Router, body: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn malformed_json_is_a_parse_error_not_a_plain_text_400() {
    // Unparseable input used to fall to axum's `Json` rejection: HTTP 400 with a
    // text/plain body, which no JSON-RPC client can read.
    let (status, body) = post_raw(build().await, "{not json").await;
    assert_eq!(status, StatusCode::OK);
    let resp: Value = serde_json::from_slice(&body).expect("a JSON-RPC body");
    assert_eq!(resp["jsonrpc"], json!("2.0"));
    assert_eq!(resp["error"]["code"], json!(-32700));
    assert_eq!(resp["id"], Value::Null);
}

#[tokio::test]
async fn wrong_jsonrpc_version_is_invalid_request() {
    let (_status, resp) = post_rpc(
        build().await,
        json!({ "jsonrpc": "1.0", "id": "1", "method": "tasks/list", "params": {} }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32600));
    // The id is echoed, so a client can correlate the rejection.
    assert_eq!(resp["id"], json!("1"));
}

#[tokio::test]
async fn missing_jsonrpc_or_method_is_invalid_request() {
    let (_status, no_version) = post_rpc(
        build().await,
        json!({ "id": "1", "method": "tasks/list", "params": {} }),
    )
    .await;
    assert_eq!(no_version["error"]["code"], json!(-32600));

    // Previously a missing `method` reported -32601 "Method not found", which
    // describes a well-formed request naming an unknown method.
    let (_status, no_method) = post_rpc(
        build().await,
        json!({ "jsonrpc": "2.0", "id": "1", "params": {} }),
    )
    .await;
    assert_eq!(no_method["error"]["code"], json!(-32600));
}

#[tokio::test]
async fn batch_request_is_rejected_as_invalid_request() {
    // Neither upstream A2A server implements batching. a2a-python rejects it
    // explicitly with -32600; Rust used to report -32601, which claims the
    // array itself named an unknown method.
    let (_status, resp) = post_rpc(
        build().await,
        json!([{ "jsonrpc": "2.0", "id": "1", "method": "tasks/list", "params": {} }]),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32600));
    assert!(resp["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Batch requests are not supported"));
}

#[tokio::test]
async fn notification_is_answered_with_a_null_id() {
    // Locked deliberately: strict JSON-RPC 2.0 says a notification gets no
    // response, but both upstream A2A servers answer it with `"id": null`
    // (a2a-python jsonrpc_dispatcher.py, a2a-js jsonrpc_transport_handler.ts:87
    // `id: requestId = null`), and neither has a notification code path. Rust
    // follows the transport authority rather than diverging alone.
    let (status, resp) = post_rpc(
        build().await,
        json!({ "jsonrpc": "2.0", "method": "ListTasks", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resp["id"], Value::Null);
    assert!(resp["result"]["tasks"].is_array());
}

#[tokio::test]
async fn non_json_content_type_is_unsupported_media_type() {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "text/plain")
        .body(Body::from("{}"))
        .unwrap();
    let resp = build().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

/// Test authenticator: accepts `Authorization: Bearer good` as principal `u1`
/// and `Bearer other` as principal `u2`; rejects anything else.
struct TestAuth;

#[async_trait]
impl apcore_kit::a2a::Authenticator for TestAuth {
    async fn authenticate(
        &self,
        headers: &std::collections::HashMap<String, String>,
    ) -> Option<apcore::context::Identity> {
        // `weak` is a principal of a *different* identity type, so an ACL
        // `identity_types` condition can tell it apart from `u1` / `u2`.
        let (principal, identity_type) = match headers.get("authorization").map(String::as_str) {
            Some("Bearer good") => ("u1", "test"),
            Some("Bearer other") => ("u2", "test"),
            Some("Bearer weak") => ("u3", "untrusted"),
            _ => return None,
        };
        Some(apcore::context::Identity::new(
            principal.into(),
            identity_type.into(),
            vec![],
            std::collections::HashMap::new(),
        ))
    }
    fn security_schemes(&self) -> Option<Value> {
        Some(json!({ "bearer": { "type": "http", "scheme": "bearer" } }))
    }
}

async fn build_with_auth() -> axum::Router {
    let (router, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(echo_registry()),
        crate::remote_a2a_config(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");
    router
}

async fn versioned_rpc(
    app: &axum::Router,
    bearer: &str,
    version: Option<&str>,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    let mut request = Request::post("/")
        .header("content-type", "application/json")
        .header("authorization", bearer);
    if let Some(version) = version {
        request = request.header("a2a-version", version);
    }
    let response = app
        .clone()
        .oneshot(
            request
                .body(Body::from(
                    json!({
                        "jsonrpc":"2.0","id":id,"method":method,"params":params
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let value = body_json(response).await;
    assert_eq!(value["id"], id);
    value
}

fn versioned_send(skill: &str, context: &str, immediate: bool) -> Value {
    json!({
        "message":{"messageId":uuid::Uuid::new_v4().to_string(),"role":"ROLE_USER","parts":[{"data":{"echo":true}}],"contextId":context},
        "configuration":{"returnImmediately":immediate},
        "metadata":{"skillId":skill}
    })
}

#[cfg(feature = "openapi")]
#[test]
fn standalone_a2a_requires_host_governance_before_backend_loading() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("acl.yaml"),
        "default_effect: deny\nrules: []\n",
    )
    .unwrap();
    let settings = [
        (
            "APCORE_JWT_SECRET",
            "local-test-signing-key-for-rust-a2a-cli",
        ),
        ("APCORE_A2A_ACL_FILE", "acl.yaml"),
        ("APCORE_A2A_AUDIT_FILE", "."),
    ];
    for configured in 0..=settings.len() {
        let (expected, _) = settings[configured.min(settings.len() - 1)];
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-a2a"));
        command
            .current_dir(project.path())
            .env_remove("APCORE_A2A_JWT_ISSUER")
            .env_remove("APCORE_A2A_JWT_AUDIENCE");
        for (name, _) in settings {
            command.env_remove(name);
        }
        command.envs(settings[..configured].iter().copied());
        let output = command
            .args(["--from-openapi", "absent.json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("absent.json"), "{stderr}");
    }
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn standalone_a2a_authenticates_authorizes_and_persists_audit() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt;

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let service = axum::Router::new().route(
        "/status",
        axum::routing::get(move || async move {
            counter.fetch_add(1, Ordering::Relaxed);
            axum::Json(json!({"ok": true, "value": "a2a-test-output-marker"}))
        }),
    );
    let upstream_task = tokio::spawn(async move { axum::serve(upstream, service).await.unwrap() });
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reservation.local_addr().unwrap().port().to_string();

    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("openapi.json"),
        json!({
            "openapi": "3.0.3", "info": {"title": "Test", "version": "1"},
            "servers": [{"url": format!("http://{upstream_addr}")}],
            "paths": {
                "/status": {"get": {"operationId": "readStatus", "responses": {"200": {"description": "OK"}}}},
                "/blocked": {"get": {"operationId": "blockedStatus", "responses": {"200": {"description": "OK"}}}}
            }
        }).to_string(),
    ).unwrap();
    std::fs::write(
        project.path().join("acl.yaml"),
        "default_effect: deny\nrules:\n  - callers: ['*']\n    targets: [read_status]\n    effect: allow\n",
    ).unwrap();

    const SECRET: &str = "local-test-signing-key-for-rust-a2a-cli";
    drop(reservation);
    let mut process = tokio::process::Command::new(env!("CARGO_BIN_EXE_apcore-a2a"))
        .kill_on_drop(true)
        .current_dir(project.path())
        .env("APCORE_JWT_SECRET", SECRET)
        .env("APCORE_A2A_JWT_ISSUER", "local-test-issuer")
        .env("APCORE_A2A_JWT_AUDIENCE", "local-test-audience")
        .env("APCORE_A2A_ACL_FILE", "acl.yaml")
        .env("APCORE_A2A_AUDIT_FILE", "audit.jsonl")
        .env_remove("RUST_LOG")
        .stderr(std::process::Stdio::piped())
        .args([
            "--from-openapi",
            "openapi.json",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
        ])
        .spawn()
        .unwrap();
    let endpoint = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(
                process.try_wait().unwrap().is_none(),
                "A2A exited before becoming ready"
            );
            if client
                .get(format!("{endpoint}/health"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("A2A startup timed out");

    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &json!({"sub": "test-host", "exp": 4102444800_u64, "iss": "local-test-issuer", "aud": "local-test-audience"}),
        &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes()),
    ).unwrap();
    let send = |skill: &str| {
        let mut params = versioned_send(skill, "standalone", false);
        params["message"]["parts"][0]["data"] = json!({});
        client
            .post(&endpoint)
            .header("a2a-version", "1.0")
            .json(&json!({"jsonrpc":"2.0", "id":"call", "method":"SendMessage", "params":params}))
    };
    let unauthorized = send("read_status").send().await.unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    for (skill, expected) in [
        ("blocked_status", "TASK_STATE_REJECTED"),
        ("read_status", "TASK_STATE_COMPLETED"),
    ] {
        let reply: Value = send(skill)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            reply["result"]["task"]["status"]["state"], expected,
            "{reply}"
        );
    }
    let log = std::fs::read_to_string(project.path().join("audit.jsonl")).unwrap();
    let records: Vec<apcore::audit::AuditRecord> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].outcome, apcore::audit::AuditOutcome::Denied);
    assert_eq!(records[1].phase, apcore::audit::AuditPhase::Intent);
    assert_eq!(records[2].outcome, apcore::audit::AuditOutcome::Ok);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    process.kill().await.unwrap();
    let mut trace = String::new();
    process
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut trace)
        .await
        .unwrap();
    assert!(
        trace.contains("a2a.invoke") && trace.contains("read_status"),
        "{trace}"
    );
    assert!(trace.contains(&records[2].trace_id), "{trace}");
    assert!(!trace.contains("a2a-test-output-marker"), "{trace}");
    upstream_task.abort();
}

#[tokio::test]
async fn registry_backend_uses_configured_authorization_approval_and_audit() {
    use apcore::approval::InMemoryApprovalHandler;
    use apcore::audit::{AuditApprovalStatus, AuditPhase, InMemoryAuditSink};
    use apcore_kit::config::{ACLRule, ApprovalRequirement};

    let mut allow = ACLRule::new(vec!["*".into()], vec!["test.echo".into()], "allow");
    allow.conditions = Some(json!({"identity_types": ["test"]}));
    allow.approval = Some(ApprovalRequirement::Required);
    let audit = Arc::new(InMemoryAuditSink::default());
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(ACLAuthorizer::new(ACL::new(
        vec![allow],
        "deny",
        None,
    ))));
    governed.audit_sink = Some(audit.clone());
    governed.approval_handler = Some(Arc::new(InMemoryApprovalHandler::new("approved")));

    let config = APCoreA2AConfig {
        governance: Some(governed),
        authenticator: Some(apcore_kit::a2a::HostAuthenticator::new(Arc::new(TestAuth))),
        ..Default::default()
    };
    let (app, _) = build_app(BackendSource::Registry(echo_registry()), config)
        .await
        .expect("build governed registry backend");

    assert!(public_skills(app.clone()).await.is_empty());
    for (bearer, expected) in [
        ("Bearer weak", "TASK_STATE_REJECTED"),
        ("Bearer good", "TASK_STATE_COMPLETED"),
    ] {
        let reply = versioned_rpc(
            &app,
            bearer,
            Some("1.0"),
            "governed",
            "SendMessage",
            versioned_send("test.echo", "governed-registry", false),
        )
        .await;
        assert_eq!(
            reply["result"]["task"]["status"]["state"], expected,
            "{reply}"
        );
    }
    let records = audit.records();
    assert_eq!(
        records
            .iter()
            .filter(|r| r.phase == AuditPhase::Intent)
            .count(),
        1
    );
    assert!(records.iter().any(|r| {
        r.phase == AuditPhase::Outcome
            && r.module_id == "test.echo"
            && r.approval_status == AuditApprovalStatus::Approved
            && r.approval_correlation_id.is_some()
    }));
}

#[tokio::test]
async fn governed_a2a_approval_resumes_without_exposing_the_credential() {
    use apcore::approval::{
        ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
        ApprovalVerification, InMemoryApprovalHandler,
    };
    use apcore_kit::config::{ACLRule, ApprovalRequirement};

    #[derive(Debug)]
    struct HostReview {
        grants: InMemoryApprovalHandler,
        pending: std::sync::Mutex<Option<ApprovalBinding>>,
    }

    #[async_trait]
    impl apcore::ApprovalAuditCoordinator for HostReview {
        async fn confirm_approval_audit(
            &self,
            _correlation_id: &str,
            _attempt_id: &str,
            _audit_id: &str,
            _receipt: Option<&str>,
        ) -> Result<apcore::AuditGateConfirmResult, ModuleError> {
            Ok(apcore::AuditGateConfirmResult {
                confirmed: true,
                gate_state: apcore::ApprovalAuditGateState::Confirmed,
                reason: None,
            })
        }
    }

    #[async_trait]
    impl ApprovalHandler for HostReview {
        async fn request_approval(
            &self,
            request: &ApprovalRequest,
        ) -> Result<ApprovalResult, ModuleError> {
            self.pending.lock().unwrap().clone_from(&request.binding);
            let mut result = self.grants.request_approval(request).await?;
            result.reason = self.grants.last_issued_credential();
            Ok(result)
        }

        async fn verify_approval(
            &self,
            credential: &str,
            binding: &ApprovalBinding,
            now_ms: i64,
        ) -> Result<ApprovalVerification, ModuleError> {
            self.grants
                .verify_approval(credential, binding, now_ms)
                .await
        }

        async fn consume_approval(
            &self,
            credential: &str,
            binding: &ApprovalBinding,
            now_ms: i64,
        ) -> Result<ApprovalConsumeResult, ModuleError> {
            self.grants
                .consume_approval(credential, binding, now_ms)
                .await
        }
    }

    let mut reviewed = ACLRule::new(vec!["*".into()], vec!["test.echo".into()], "allow");
    reviewed.conditions = Some(json!({"arguments":{"has_key":["echo"]}}));
    reviewed.approval = Some(ApprovalRequirement::Required);
    let ordinary = ACLRule::new(vec!["*".into()], vec!["test.echo".into()], "allow");
    let audit = Arc::new(apcore::InMemoryAuditSink::default());
    let approval = Arc::new(HostReview {
        grants: InMemoryApprovalHandler::new("pending"),
        pending: std::sync::Mutex::new(None),
    });
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(ACL::new(
        vec![reviewed, ordinary],
        "deny",
        None,
    ))));
    governance.audit_sink = Some(audit.clone());
    governance.approval_handler = Some(approval.clone());
    governance.approval_audit_coordinator = Some(approval.clone());
    let config = APCoreA2AConfig {
        governance: Some(governance),
        authenticator: Some(apcore_kit::a2a::HostAuthenticator::new(Arc::new(TestAuth))),
        ..Default::default()
    };
    let (app, _) = build_app(BackendSource::Registry(echo_registry()), config)
        .await
        .unwrap();
    let send = |bearer, data: Value| {
        let mut params = versioned_send("test.echo", "review-context", false);
        params["message"]["parts"][0]["data"] = data;
        versioned_rpc(&app, bearer, Some("1.0"), "review", "SendMessage", params)
    };
    let pending = send("Bearer good", json!({"echo":true})).await;
    let task = &pending["result"]["task"];
    assert_eq!(
        task["status"]["state"], "TASK_STATE_INPUT_REQUIRED",
        "{pending}"
    );
    let task_id = task["id"].as_str().unwrap();
    let binding = approval.pending.lock().unwrap().take().unwrap();
    assert!(!binding.registry_namespace.is_empty());
    assert_eq!(binding.resolved_module_id, "test.echo");
    assert_eq!(binding.module_version, "1.0.0");
    assert!(!binding.version_slot.is_empty());
    assert!(binding.registration_generation >= 1);
    assert_eq!(binding.caller_id, None);
    assert_eq!(
        binding.identity_projection.as_deref(),
        Some("[\"test\",\"u1\"]")
    );
    assert!(!binding.canonical_args_digest.is_empty());
    assert_eq!(
        binding.digest_encoding_version,
        apcore::ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION
    );
    let credential = approval.grants.last_issued_credential().unwrap();
    assert!(!pending.to_string().contains(&credential));
    assert_eq!(
        task["status"]["message"]["parts"][0]["text"],
        "Approval required"
    );
    assert_eq!(
        task["metadata"]["apcore"]["approval_correlation_id"],
        "corr-1"
    );
    let stored = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "poll",
        "GetTask",
        json!({"id":task_id}),
    )
    .await;
    assert_eq!(
        stored["result"]["status"]["state"], "TASK_STATE_INPUT_REQUIRED",
        "{stored}"
    );
    assert!(!stored.to_string().contains(&credential));
    assert_eq!(stored["result"]["metadata"], task["metadata"]);

    let stream = app
        .clone()
        .oneshot(
            Request::post("/")
                .header("authorization", "Bearer good")
                .header("content-type", "application/json")
                .header("a2a-version", "1.0")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "stream-review",
                        "method": "SendStreamingMessage",
                        "params": versioned_send("test.echo", "stream-review", false),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let frames = remaining_stream_events(stream.into_body().into_data_stream()).await;
    let update = &frames.last().unwrap()["statusUpdate"];
    assert_eq!(
        update["status"]["state"], "TASK_STATE_INPUT_REQUIRED",
        "{frames:?}"
    );
    assert_eq!(
        update["status"]["message"]["parts"][0]["text"],
        "Approval required"
    );
    assert_eq!(
        update["metadata"]["apcore"]["approval_correlation_id"],
        "corr-2"
    );
    let stream_credential = approval.grants.last_issued_credential().unwrap();
    assert_ne!(stream_credential, credential);
    assert!(!json!(frames).to_string().contains(&stream_credential));
    let stream_task = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "poll-stream",
        "GetTask",
        json!({"id": update["taskId"]}),
    )
    .await;
    assert_eq!(stream_task["result"]["metadata"], update["metadata"]);
    assert!(!stream_task.to_string().contains(&stream_credential));
    approval
        .grants
        .issue_grant(&credential, binding, "approved", None, None);

    for (bearer, value) in [("Bearer other", true), ("Bearer good", false)] {
        let response = send(bearer, json!({"echo":value,"_approval_token":credential})).await;
        assert_eq!(
            response["result"]["task"]["status"]["state"], "TASK_STATE_REJECTED",
            "{response}"
        );
        assert!(!response.to_string().contains(&credential));
    }
    let data = json!({"echo":true,"_approval_token":credential});
    let completed = send("Bearer good", data.clone()).await;
    assert_eq!(
        completed["result"]["task"]["status"]["state"], "TASK_STATE_COMPLETED",
        "{completed}"
    );
    assert_eq!(
        completed["result"]["task"]["artifacts"][0]["parts"][0]["data"],
        json!({"echo":true})
    );
    let replay = send("Bearer good", data).await;
    assert_eq!(
        replay["result"]["task"]["status"]["state"], "TASK_STATE_REJECTED",
        "{replay}"
    );
    let records = audit.records();
    assert_eq!(
        records
            .iter()
            .filter(|record| record.execution_state == apcore::ExecutionState::Executed)
            .count(),
        1
    );
    assert!(!serde_json::to_string(&records)
        .unwrap()
        .contains(&credential));
}

#[tokio::test]
async fn extensions_backend_uses_explicit_discovery_and_governance() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("echo.rs"),
        "// resolved by the test factory",
    )
    .unwrap();
    let discoverer = apcore_kit::toolkit::DefaultDiscoverer::new()
        .with_factory(Arc::new(|_| Ok(Some(Box::new(EchoModule)))));
    let audit = Arc::new(apcore::InMemoryAuditSink::default());
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(allow_all_acl("*", "allow"))));
    governance.audit_sink = Some(audit.clone());
    let host = apcore_kit::a2a::APCoreA2A::builder()
        .extension_discoverer(discoverer)
        .governance(governance)
        .build();
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::ExtensionsDir(directory.path().to_path_buf()),
        host.config().clone(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("assemble a governed backend from the extensions directory");
    assert_eq!(public_skills(app.clone()).await, vec!["echo"]);

    let reply = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "extension",
        "SendMessage",
        versioned_send("echo", "governed-extension", false),
    )
    .await;
    assert_eq!(
        reply["result"]["task"]["status"]["state"], "TASK_STATE_COMPLETED",
        "{reply}"
    );
    assert_eq!(audit.records().len(), 2);
}

#[tokio::test]
async fn invalid_governance_fails_before_backend_loading() {
    let config = APCoreA2AConfig {
        governance: Some(GovernedConfig::default()),
        ..Default::default()
    };
    for (source, expected) in [
        (
            BackendSource::ExtensionsDir("missing".into()),
            "require an Authorizer and an AuditSink",
        ),
        (
            BackendSource::Executor(Arc::new(Executor::new_default(echo_registry()))),
            "configured on the supplied Executor",
        ),
    ] {
        assert!(matches!(
            build_app(source, config.clone()).await,
            Err(apcore_kit::a2a::APCoreA2AError::Config(message)) if message.contains(expected)
        ));
    }
}

#[tokio::test]
async fn governed_network_serving_requires_an_authenticator() {
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(allow_all_acl("*", "allow"))));
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let sources = [
        (
            BackendSource::Registry(echo_registry()),
            APCoreA2AConfig {
                governance: Some(governance),
                ..Default::default()
            },
        ),
        (
            BackendSource::Executor(governed_acl_executor(
                echo_registry(),
                allow_all_acl("*", "allow"),
            )),
            APCoreA2AConfig::default(),
        ),
    ];
    for (source, mut config) in sources {
        // An empty bind host errors immediately if this reaches the bind configuration path.
        config.host.clear();
        assert!(matches!(
            apcore_kit::a2a::async_serve(source, config).await,
            Err(apcore_kit::a2a::APCoreA2AError::Config(message)) if message.contains("requires an Authenticator")
        ));
    }
}

#[tokio::test]
async fn network_serving_rejects_legacy_or_unconfigured_executors() {
    let mut permissive = GovernedConfig::default();
    permissive.authorizer = Some(Arc::new(AllowAllAuthorizer));
    permissive.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let sources = [
        BackendSource::Registry(echo_registry()),
        BackendSource::Executor(Arc::new(Executor::new_default(echo_registry()))),
        BackendSource::Executor(Arc::new(Executor::in_memory_governed(
            echo_registry(),
            GovernedConfig::default(),
        ))),
        BackendSource::Executor(Arc::new(Executor::in_memory_governed(
            echo_registry(),
            permissive,
        ))),
    ];
    for source in sources {
        let config = APCoreA2AConfig {
            host: String::new(),
            ..Default::default()
        };
        assert!(matches!(
            apcore_kit::a2a::async_serve_with_auth(source, config, Some(Arc::new(TestAuth))).await,
            Err(apcore_kit::a2a::APCoreA2AError::Config(message)) if message.contains("governance") || message.contains("remote BoundEntry")
        ));
    }
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn openapi_backend_governs_discovered_operations() {
    let directory = tempfile::tempdir().unwrap();
    let spec = directory.path().join("openapi.json");
    std::fs::write(
        &spec,
        json!({
            "openapi": "3.0.3",
            "info": {"title": "Governed A2A test", "version": "1.0.0"},
            "servers": [{"url": "http://127.0.0.1:1"}],
            "paths": {"/items": {"get": {"operationId": "listItems", "responses": {
                "200": {"description": "OK"}
            }}}}
        })
        .to_string(),
    )
    .unwrap();
    let audit = Arc::new(apcore::InMemoryAuditSink::default());
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(ACL::new(vec![], "deny", None))));
    governance.audit_sink = Some(audit.clone());
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::OpenApi {
            spec: spec.to_str().unwrap().to_owned(),
            options: Box::default(),
        },
        APCoreA2AConfig {
            governance: Some(governance),
            ..Default::default()
        },
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("assemble a governed OpenAPI backend");
    assert!(public_skills(app.clone()).await.is_empty());
    let reply = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "openapi",
        "SendMessage",
        versioned_send("list_items", "governed-openapi", false),
    )
    .await;
    assert_eq!(
        reply["result"]["task"]["status"]["state"], "TASK_STATE_REJECTED",
        "{reply}"
    );
    let records = audit.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].module_id, "list_items");
    assert_eq!(records[0].outcome, apcore::audit::AuditOutcome::Denied);
}

const ARTIFACT_SKILL: &str = "test.download";

struct ArtifactModule {
    identifier: &'static str,
    requires_approval: bool,
}

#[async_trait]
impl Module for ArtifactModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "download": {"type": "string", "minLength": 4, "x-a2a-artifact": true},
                "duplicate": {"type": "string", "x-a2a-artifact": true},
                "private": {"type": "string", "x-a2a-artifact": true, "x-sensitive": true}
            },
            "required": ["download", "duplicate", "private"],
        })
    }

    fn description(&self) -> &str {
        "Returns an opaque download identifier"
    }

    fn annotations(&self) -> apcore::ModuleAnnotations {
        apcore::ModuleAnnotations {
            requires_approval: self.requires_approval,
            ..Default::default()
        }
    }

    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(download_output(self.identifier))
    }
}

fn download_output(identifier: &str) -> Value {
    json!({"download": identifier, "duplicate": identifier, "private": "private"})
}

#[derive(Default)]
struct RecordingArtifactResolver {
    calls: std::sync::Mutex<Vec<(String, String)>>,
    reinstate: Option<Arc<Registry>>,
}

#[async_trait]
impl apcore_kit::a2a::ArtifactResolver for RecordingArtifactResolver {
    async fn resolve(
        &self,
        identifier: &str,
        identity: &apcore::Identity,
    ) -> Result<Option<apcore_kit::a2a::HostedArtifact>, Box<dyn std::error::Error + Send + Sync>>
    {
        self.calls
            .lock()
            .unwrap()
            .push((identifier.into(), identity.id().into()));
        if identity.id() != "u1" {
            return Ok(None);
        }
        if let Some(registry) = &self.reinstate {
            let module = registry.get(ARTIFACT_SKILL).unwrap().unwrap();
            let descriptor = registry.get_definition(ARTIFACT_SKILL).unwrap().unwrap();
            assert!(registry.unregister(ARTIFACT_SKILL).unwrap());
            registry
                .reinstate_internal(ARTIFACT_SKILL, module, descriptor)
                .unwrap();
        }
        Ok(Some(apcore_kit::a2a::HostedArtifact {
            url: "https://downloads.example/report?signature=test".to_owned(),
            filename: "report.csv".to_owned(),
            media_type: "text/csv".to_owned(),
            size_bytes: 216,
            expires_at: f64::from(u32::MAX),
        }))
    }
}

struct RejectFixtureCredentials;

#[async_trait]
impl apcore_kit::a2a::Authenticator for RejectFixtureCredentials {
    async fn authenticate(
        &self,
        _: &std::collections::HashMap<String, String>,
    ) -> Option<apcore::Identity> {
        None
    }
    fn security_schemes(&self) -> Option<Value> {
        None
    }
}

async fn artifact_server(
    module: ArtifactModule,
    authenticated: bool,
    enable_links: bool,
    reinstate: bool,
    acl: Option<apcore_kit::config::ACL>,
) -> (axum::Router, Arc<RecordingArtifactResolver>) {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(ARTIFACT_SKILL, Box::new(module))
        .unwrap();
    let backend = match acl {
        Some(acl) => governed_executor(registry.clone(), acl),
        None => Executor::in_memory_governed(registry.clone(), crate::remote_a2a_governance()),
    };
    let resolver = Arc::new(RecordingArtifactResolver {
        reinstate: reinstate.then_some(registry.clone()),
        ..Default::default()
    });
    let config = APCoreA2AConfig {
        artifact_links: enable_links.then(|| {
            apcore_kit::a2a::ArtifactLinkPolicy::new(resolver.clone(), ["downloads.example"])
                .unwrap()
        }),
        ..Default::default()
    };
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(crate::fixture_remote_entry(registry, backend)),
        config,
        Some(if authenticated {
            Arc::new(TestAuth) as Arc<dyn apcore_kit::a2a::Authenticator>
        } else {
            Arc::new(RejectFixtureCredentials)
        }),
    )
    .await
    .unwrap();
    (app, resolver)
}

async fn artifact_reply(app: &axum::Router, token: &str) -> Value {
    versioned_rpc(
        app,
        token,
        Some("1.0"),
        "artifact",
        "SendMessage",
        versioned_send(ARTIFACT_SKILL, "download-context", false),
    )
    .await
}

#[tokio::test]
async fn hosted_artifact_links_append_metadata_after_verified_unary_output() {
    let (app, resolver) = artifact_server(
        ArtifactModule {
            identifier: "download_1",
            requires_approval: false,
        },
        true,
        true,
        false,
        None,
    )
    .await;
    for (token, allowed) in [("Bearer good", true), ("Bearer other", false)] {
        let reply = artifact_reply(&app, token).await;
        assert_eq!(
            reply["result"]["task"]["status"]["state"],
            "TASK_STATE_COMPLETED"
        );
        let mut expected = vec![json!({"data": download_output("download_1")})];
        if allowed {
            expected.push(json!({
                "url": "https://downloads.example/report?signature=test",
                "filename": "report.csv",
                "mediaType": "text/csv"
            }));
        }
        assert_eq!(
            reply["result"]["task"]["artifacts"][0]["parts"],
            json!(expected)
        );
    }
    assert_eq!(
        *resolver.calls.lock().unwrap(),
        [
            ("download_1".into(), "u1".into()),
            ("download_1".into(), "u2".into()),
        ]
    );
}

#[tokio::test]
async fn hosted_artifact_links_leave_ordinary_output_when_projection_is_ineligible() {
    for (authenticated, enabled) in [(true, false), (false, true)] {
        let (app, resolver) = artifact_server(
            ArtifactModule {
                identifier: "download_1",
                requires_approval: false,
            },
            authenticated,
            enabled,
            false,
            None,
        )
        .await;
        if authenticated {
            let reply = artifact_reply(&app, "Bearer good").await;
            assert_eq!(
                reply["result"]["task"]["artifacts"][0]["parts"],
                json!([{"data": download_output("download_1")}])
            );
        } else {
            let response = app
                .oneshot(Request::post("/").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        assert!(resolver.calls.lock().unwrap().is_empty());
    }
    let (app, resolver) = artifact_server(
        ArtifactModule {
            identifier: "bad",
            requires_approval: false,
        },
        true,
        true,
        false,
        None,
    )
    .await;
    let reply = artifact_reply(&app, "Bearer good").await;
    assert_eq!(
        reply["result"]["task"]["status"]["state"],
        "TASK_STATE_FAILED"
    );
    assert!(reply["result"]["task"]["artifacts"][0].is_null());
    assert!(resolver.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hosted_artifact_links_reject_a_reinstated_registration() {
    let (app, resolver) = artifact_server(
        ArtifactModule {
            identifier: "download_1",
            requires_approval: false,
        },
        true,
        true,
        true,
        None,
    )
    .await;
    let reply = artifact_reply(&app, "Bearer good").await;
    assert_eq!(
        reply["result"]["task"]["artifacts"][0]["parts"],
        json!([
            {"data": download_output("download_1")}
        ])
    );
    assert_eq!(
        *resolver.calls.lock().unwrap(),
        [("download_1".into(), "u1".into())]
    );
}

#[tokio::test]
async fn hosted_artifact_links_do_not_resolve_a_call_that_requires_approval() {
    let (app, resolver) = artifact_server(
        ArtifactModule {
            identifier: "download_1",
            requires_approval: true,
        },
        true,
        true,
        false,
        None,
    )
    .await;
    let reply = artifact_reply(&app, "Bearer good").await;
    assert_eq!(
        reply["result"]["task"]["status"]["state"],
        "TASK_STATE_REJECTED"
    );
    assert!(reply["result"]["task"]["artifacts"][0].is_null());
    assert!(resolver.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hosted_artifact_links_do_not_resolve_a_call_refused_by_acl() {
    let (app, resolver) = artifact_server(
        ArtifactModule {
            identifier: "download_1",
            requires_approval: false,
        },
        true,
        true,
        false,
        Some(apcore_kit::config::ACL::new(vec![], "deny", None)),
    )
    .await;
    let reply = artifact_reply(&app, "Bearer good").await;
    assert_eq!(
        reply["result"]["task"]["status"]["state"],
        "TASK_STATE_REJECTED"
    );
    assert!(reply["result"]["task"]["artifacts"][0].is_null());
    assert!(resolver.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a2a_v1_wire_negotiates_before_execution_and_preserves_legacy_methods() {
    let app = build_with_auth().await;
    for method in ["message/send", "SendMessage"] {
        let reply = versioned_rpc(
            &app,
            "Bearer good",
            Some("99.0"),
            "unsupported",
            method,
            versioned_send("test.echo", "rejected", false),
        )
        .await;
        assert_eq!(reply["error"]["code"], -32009);
    }
    let reply = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "empty",
        "ListTasks",
        json!({}),
    )
    .await;
    assert_eq!(
        reply["result"],
        json!({"tasks":[],"totalSize":0,"pageSize":50,"nextPageToken":""})
    );
    let (legacy, compat) = (None, Some(""));
    for version in [legacy, compat, Some("0.3")] {
        let reply = versioned_rpc(
            &app,
            "Bearer good",
            version,
            "legacy",
            "message/send",
            versioned_send("test.echo", "legacy", false),
        )
        .await;
        assert_eq!(reply["result"]["status"]["state"], "TASK_STATE_COMPLETED");
        assert!(reply["result"]["id"].is_string());
    }
    let card = body_json(
        app.clone()
            .oneshot(
                Request::get("/.well-known/agent-card.json")
                    .header("a2a-version", "1.0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(card["supportedInterfaces"][0]["protocolVersion"], "1.0");
    assert_eq!(card["capabilities"]["streaming"], true);
    assert_eq!(card["capabilities"]["pushNotifications"], false);
    for (method, code) in [
        ("SendStreamingMessage", -32602),
        ("SubscribeToTask", -32602),
        ("CreateTaskPushNotificationConfig", -32003),
    ] {
        let reply = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "optional",
            method,
            json!({}),
        )
        .await;
        assert_eq!(reply["error"]["code"], code);
    }
    let legacy_card = body_json(
        app.oneshot(
            Request::get("/.well-known/agent-card.json")
                .header("a2a-version", "0.3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(legacy_card["protocolVersion"], "0.3");
    assert_eq!(legacy_card["preferredTransport"], "JSONRPC");
}

#[tokio::test]
async fn a2a_v1_streams_sdk_events_and_subscribes_to_running_owned_tasks() {
    let app = build_with_auth().await;
    let stream = |method, params: Value| {
        Request::post("/")
            .header("authorization", "Bearer good")
            .header("content-type", "application/json")
            .header("a2a-version", "1.0")
            .body(Body::from(
                json!({"jsonrpc":"2.0", "id":"stream", "method":method, "params":params})
                    .to_string(),
            ))
            .unwrap()
    };
    let send = app
        .clone()
        .oneshot(stream(
            "SendStreamingMessage",
            versioned_send("test.echo", "stream", false),
        ))
        .await
        .unwrap();
    let submitted = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "start",
        "SendMessage",
        versioned_send("test.slow", "subscription", true),
    )
    .await;
    let task_id = submitted["result"]["task"]["id"].as_str().unwrap();
    let denied = versioned_rpc(
        &app,
        "Bearer other",
        Some("1.0"),
        "denied",
        "SubscribeToTask",
        json!({"id":task_id}),
    )
    .await;
    assert_eq!(denied["error"]["code"], -32001);
    let subscription = app
        .clone()
        .oneshot(stream("SubscribeToTask", json!({"id":task_id})))
        .await
        .unwrap();
    for response in [send, subscription] {
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            to_bytes(response.into_body(), usize::MAX),
        )
        .await
        .unwrap()
        .unwrap();
        let frames: Vec<_> = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect();
        let events: Vec<_> = frames
            .into_iter()
            .map(|frame| {
                assert_eq!(frame["id"], "stream");
                serde_json::from_value::<a2a_protocol::StreamResponse>(frame["result"].clone())
                    .unwrap()
            })
            .collect();
        assert!(matches!(
            events.first(),
            Some(a2a_protocol::StreamResponse::Task(_))
        ));
        assert!(events
            .iter()
            .any(|event| matches!(event, a2a_protocol::StreamResponse::ArtifactUpdate(_))));
        assert!(
            matches!(events.last(), Some(a2a_protocol::StreamResponse::StatusUpdate(event))
            if event.status.state == a2a_protocol::TaskState::Completed)
        );
    }
    let terminal = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "terminal",
        "SubscribeToTask",
        json!({"id":task_id}),
    )
    .await;
    assert_eq!(terminal["error"]["code"], -32004);
}

#[tokio::test]
async fn a2a_v1_wire_runs_and_paginates_owned_tasks() {
    let app = build_with_auth().await;
    for context in ["keep", "keep", "other"] {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let reply = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "send",
            "SendMessage",
            versioned_send("test.echo", context, false),
        )
        .await;
        assert_eq!(
            reply["result"]["task"]["status"]["state"],
            "TASK_STATE_COMPLETED"
        );
        let task = &reply["result"]["task"];
        let get = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "get",
            "GetTask",
            json!({"id": task["id"]}),
        )
        .await;
        assert_eq!(&get["result"], task);
    }
    let sent = versioned_rpc(
        &app,
        "Bearer other",
        Some("1.0"),
        "pending",
        "SendMessage",
        versioned_send("test.slow", "keep", true),
    )
    .await;
    let task = &sent["result"]["task"];
    assert_eq!(task["status"]["state"], "TASK_STATE_SUBMITTED");
    let get = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "foreign",
        "GetTask",
        json!({"id":task["id"]}),
    )
    .await;
    assert_eq!(get["error"]["code"], -32001);
    let cancel = versioned_rpc(
        &app,
        "Bearer other",
        Some("1.0"),
        "cancel",
        "CancelTask",
        json!({"id":task["id"]}),
    )
    .await;
    assert_eq!(cancel["result"]["status"]["state"], "TASK_STATE_CANCELED");

    let unfiltered = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "all",
        "ListTasks",
        json!({"pageSize":2}),
    )
    .await;
    assert_eq!(unfiltered["result"]["totalSize"], 3);
    assert_eq!(unfiltered["result"]["tasks"].as_array().unwrap().len(), 2);
    let first = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "first",
        "ListTasks",
        json!({
            "pageSize":1,"contextId":"keep","status":"TASK_STATE_COMPLETED","includeArtifacts":true
        }),
    )
    .await;
    assert_eq!(first["result"]["totalSize"], 2);
    assert_eq!(first["result"]["pageSize"], 1);
    assert_eq!(
        first["result"]["tasks"][0]["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let token = first["result"]["nextPageToken"].as_str().unwrap();
    assert!(!token.is_empty());
    let second = versioned_rpc(&app, "Bearer good", Some("1.0"), "second", "ListTasks", json!({
        "pageSize":1,"pageToken":token,"contextId":"keep","status":"TASK_STATE_COMPLETED","includeArtifacts":true
    })).await;
    assert_eq!(second["result"]["nextPageToken"], "");
    assert_ne!(
        first["result"]["tasks"][0]["id"],
        second["result"]["tasks"][0]["id"]
    );
    assert!(unfiltered["result"]["tasks"][0].get("artifacts").is_none());
    assert_eq!(&unfiltered["result"]["tasks"][0]["contextId"], "other",);
    let timestamp = &unfiltered["result"]["tasks"][0]["status"]["timestamp"];
    let filtered = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "timestamp",
        "ListTasks",
        json!({"contextId":"other", "statusTimestampAfter": timestamp, "historyLength": 0}),
    )
    .await;
    assert_eq!(filtered["result"]["totalSize"], 1);
    assert!(filtered["result"]["tasks"][0].get("history").is_none());

    for params in [
        json!({"pageSize":101}),
        json!({"historyLength":-1}),
        json!({"statusTimestampAfter":"invalid"}),
        json!({"pageToken": task["id"]}),
    ] {
        let reply = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "bad-filter",
            "ListTasks",
            params,
        )
        .await;
        assert_eq!(reply["error"]["code"], -32602);
    }
}

#[tokio::test]
async fn a2a_v1_wire_background_send_completes_and_approval_is_enforced() {
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .unwrap();
    let submitted = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "immediate",
        "SendMessage",
        versioned_send("test.echo", "background", true),
    )
    .await;
    assert_eq!(
        submitted["result"]["task"]["status"]["state"],
        "TASK_STATE_SUBMITTED"
    );
    let id = &submitted["result"]["task"]["id"];
    let completed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let reply = versioned_rpc(
                &app,
                "Bearer good",
                Some("1.0"),
                "poll",
                "GetTask",
                json!({"id": id}),
            )
            .await;
            if reply["result"]["status"]["state"] == "TASK_STATE_COMPLETED" {
                break reply;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("background task finished");
    assert_eq!(
        completed["result"]["artifacts"][0]["parts"][0]["data"],
        json!({"echo":true})
    );

    for (bearer, code) in [("Bearer good", -32004), ("Bearer other", -32001)] {
        let mut continuation = versioned_send("test.echo", "background", false);
        continuation["message"]["taskId"] = id.clone();
        let response = versioned_rpc(
            &app,
            bearer,
            Some("1.0"),
            "continuation",
            "SendMessage",
            continuation,
        )
        .await;
        assert_eq!(response["error"]["code"], code);
    }
    let response = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "approval",
        "SendMessage",
        versioned_send("admin.users.delete", "gated", false),
    )
    .await;
    assert_eq!(
        response["result"]["task"]["status"]["state"],
        "TASK_STATE_REJECTED"
    );
    assert_eq!(response["result"]["task"]["artifacts"], json!([]));
    let owned = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "owned",
        "ListTasks",
        json!({}),
    )
    .await;
    assert_eq!(owned["result"]["totalSize"], 2);
}

#[tokio::test]
async fn auth_rejects_unauthenticated_jsonrpc() {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":"1","method":"ListTasks","params":{}}).to_string(),
        ))
        .unwrap();
    let resp = build_with_auth().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_allows_valid_bearer_and_card_stays_public() {
    // Authenticated JSON-RPC passes.
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .header("authorization", "Bearer good")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":"1","method":"ListTasks","params":{}}).to_string(),
        ))
        .unwrap();
    let resp = build_with_auth().await.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Agent card discovery is exempt from auth.
    let card_req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let card_resp = build_with_auth().await.oneshot(card_req).await.unwrap();
    assert_eq!(card_resp.status(), StatusCode::OK);
    // Auth configured → extendedAgentCard true + security schemes present.
    let card = body_json(card_resp).await;
    assert_eq!(card["capabilities"]["extendedAgentCard"], json!(true));
    assert!(card["securitySchemes"]["bearer"].is_object());
}

/// POST a JSON-RPC request as the principal behind `bearer`.
async fn post_rpc_as(router: axum::Router, bearer: &str, body: Value) -> Value {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    body_json(resp).await
}

#[tokio::test]
async fn task_reads_are_scoped_to_the_authenticated_principal() {
    // `ListTasks` returned every caller's tasks, including the full stdout of
    // tasks other callers submitted, and `tasks/get` / `tasks/cancel` accepted
    // another principal's task id.
    let app = build_with_auth().await;

    let sent = post_rpc_as(
        app.clone(),
        "good",
        json!({
            "jsonrpc": "2.0", "id": "1", "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": { "secret": "u1-only" } }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;
    let task_id = sent["result"]["id"].as_str().expect("task id").to_string();

    // The owner sees it.
    let mine = post_rpc_as(
        app.clone(),
        "good",
        json!({ "jsonrpc": "2.0", "id": "2", "method": "ListTasks", "params": {} }),
    )
    .await;
    assert_eq!(mine["result"]["tasks"].as_array().map(Vec::len), Some(1));

    // Another principal sees nothing, and cannot reach the task by id.
    let theirs = post_rpc_as(
        app.clone(),
        "other",
        json!({ "jsonrpc": "2.0", "id": "3", "method": "ListTasks", "params": {} }),
    )
    .await;
    assert_eq!(
        theirs["result"]["tasks"].as_array().map(Vec::len),
        Some(0),
        "u2 must not see u1's tasks: {theirs:?}"
    );

    let stolen_get = post_rpc_as(
        app.clone(),
        "other",
        json!({ "jsonrpc": "2.0", "id": "4", "method": "tasks/get", "params": { "id": task_id } }),
    )
    .await;
    // Masked as not-found so the id's existence is not disclosed.
    assert_eq!(stolen_get["error"]["code"], json!(-32001));

    let stolen_cancel = post_rpc_as(
        app,
        "other",
        json!({ "jsonrpc": "2.0", "id": "5", "method": "tasks/cancel", "params": { "id": task_id } }),
    )
    .await;
    assert_eq!(stolen_cancel["error"]["code"], json!(-32001));
}

/// Fetch the Agent Card as the principal behind `bearer` and return its skill ids.
fn skill_ids(card: &Value) -> Vec<String> {
    card["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .filter_map(|s| s["id"].as_str().map(str::to_string))
        .collect()
}

/// Skills the **extended** card advertises to `bearer`'s principal
/// (srs FR-AGC-004). This is the per-caller surface; the public card is
/// resolved once for the anonymous principal and does not vary by bearer.
async fn advertised_skills(router: axum::Router, bearer: &str) -> Vec<String> {
    let req = Request::builder()
        .uri("/agent/authenticatedExtendedCard")
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::empty())
        .unwrap();
    skill_ids(&body_json(router.oneshot(req).await.unwrap()).await)
}

#[tokio::test]
async fn delegated_jwt_rechecks_current_skill_access_for_cards_and_task_operations() {
    use apcore::executor::Executor;
    use apcore_kit::a2a::{
        A2AServerFactory, ApCoreAgentExecutor, CreateOptions, DelegatedClaims,
        InMemoryPushConfigStore, InMemoryTaskStore, JWTAuthenticator, PartConverter,
        SchemaConverter,
    };
    use apcore_kit::config::{ACLAuthorizer, ACLRule, ACL};
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};

    const KEY: &str = "a2a-test-key";
    let auth = JWTAuthenticator::new(KEY)
        .with_issuer("tenant-issuer")
        .with_audience("a2a")
        .with_delegated_claims(DelegatedClaims::default());
    let mut rule = ACLRule::new(vec!["@external".into()], vec!["test.echo".into()], "allow");
    rule.conditions = Some(json!({"scopes": ["echo:read"], "subject_roles": ["allowed"]}));
    let auth = Arc::new(auth);
    let tasks = Arc::new(InMemoryTaskStore::new());
    let push = Arc::new(InMemoryPushConfigStore::new());
    let make_app = || {
        let registry = echo_registry();
        let acl = ACL::new(vec![rule.clone()], "deny", None);
        let mut governed = apcore::GovernedConfig::default();
        governed.authorizer = Some(Arc::new(ACLAuthorizer::new(acl)));
        governed.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        let executor = Executor::in_memory_governed(registry.clone(), governed);
        let entry = crate::fixture_remote_entry(registry.clone(), executor);
        let agent = Arc::new(
            ApCoreAgentExecutor::new(
                Arc::clone(entry.executor()),
                PartConverter::new(SchemaConverter::new()),
                300,
            )
            .with_bound_entry(entry),
        );
        let options = CreateOptions::new(agent, "agent", "Test agent", "0.1", "http://localhost")
            .with_auth(auth.clone())
            .with_task_store(tasks.clone())
            .with_push_config_store(push.clone());
        A2AServerFactory::new()
            .create(&registry, options)
            .unwrap()
            .0
    };
    let app = make_app();

    let sign = |subject, scope, history| {
        encode(
            &Header::new(Algorithm::HS256),
            &json!({
                "sub": subject, "iss": "tenant-issuer", "aud": "a2a",
                "exp": jsonwebtoken::get_current_timestamp() + 120,
                "roles": ["allowed"], "scope": scope,
                "act": {"sub": "shared-actor", "act": {"sub": history, "roles": ["allowed"]}}
            }),
            &EncodingKey::from_secret(KEY.as_bytes()),
        )
        .unwrap()
    };
    let broad = sign("alice", "echo:read echo:write", "old-actor");
    let refreshed = sign("alice", "echo:read", "new-actor");
    let narrowed = sign("alice", "echo:write", "new-actor");
    let other_subject = sign("bob", "echo:read echo:write", "old-actor");
    assert_eq!(advertised_skills(app.clone(), &broad).await, ["test.echo"]);
    assert!(advertised_skills(app.clone(), &narrowed).await.is_empty());

    let rpc = |method: &str, params: Value| json!({"jsonrpc": "2.0", "id": "1", "method": method, "params": params});
    let send_params = json!({
        "message": {"messageId": "m1", "role": "ROLE_USER", "parts": [{"data": {"result": "alice-only"}}]},
        "metadata": {"skillId": "test.echo"}
    });
    let submitted = post_rpc_as(
        app.clone(),
        &broad,
        rpc("message/send", send_params.clone()),
    )
    .await;
    assert_eq!(
        submitted["result"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
    let task_id = submitted["result"]["id"].as_str().unwrap();
    let set = post_rpc_as(app.clone(), &broad, rpc("tasks/pushNotificationConfig/set", json!({"id": task_id, "pushNotificationConfig": {"url": "https://example.test/events"}}))).await;
    assert_eq!(set["result"]["taskId"], task_id);
    drop(app);
    let app = make_app();

    for bearer in [&narrowed, &other_subject] {
        for method in [
            "tasks/get",
            "tasks/cancel",
            "tasks/pushNotificationConfig/get",
            "tasks/pushNotificationConfig/delete",
        ] {
            let reply = post_rpc_as(app.clone(), bearer, rpc(method, json!({"id": task_id}))).await;
            assert_eq!(reply["error"]["code"], -32001, "{method}: {reply}");
        }
        let listing = post_rpc_as(app.clone(), bearer, rpc("ListTasks", json!({}))).await;
        assert_eq!(listing["result"]["tasks"], json!([]));
        let mut continuation = send_params.clone();
        continuation["message"]["taskId"] = json!(task_id);
        let reply = post_rpc_as(app.clone(), bearer, rpc("message/send", continuation)).await;
        assert_eq!(reply["error"]["code"], -32001);
    }

    let owned = post_rpc_as(
        app.clone(),
        &refreshed,
        rpc("tasks/get", json!({"id": task_id})),
    )
    .await;
    assert_eq!(owned["result"], submitted["result"]);
    let listing = post_rpc_as(app.clone(), &refreshed, rpc("ListTasks", json!({}))).await;
    assert_eq!(listing["result"]["tasks"], json!([submitted["result"]]));
    let config = post_rpc_as(
        app,
        &refreshed,
        rpc("tasks/pushNotificationConfig/get", json!({"id": task_id})),
    )
    .await;
    assert_eq!(
        config["result"]["pushNotificationConfig"]["url"],
        "https://example.test/events"
    );
}

/// Skills the **public** card advertises (srs FR-AGC-003) — no credentials,
/// resolved for the anonymous principal at build time.
async fn public_skills(router: axum::Router) -> Vec<String> {
    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    skill_ids(&body_json(router.oneshot(req).await.unwrap()).await)
}

/// Whether `bearer`'s principal can actually invoke `skill_id`.
///
/// An ACL denial reaches the caller as a REJECTED task carrying the fixed
/// "Access denied" string (srs FR-ERR-003 / FR-ERR-012), which is exactly what
/// distinguishes "refused by the ACL" from "ran and failed" (`test.guard` fails
/// with an invalid-input message, not this one).
async fn is_callable(router: axum::Router, bearer: &str, skill_id: &str) -> bool {
    let sent = post_rpc_as(
        router,
        bearer,
        json!({
            "jsonrpc": "2.0", "id": "1", "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": {} }] },
                "metadata": { "skillId": skill_id }
            }
        }),
    )
    .await;
    let text = sent["result"]["status"]["message"]["parts"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    text != "Access denied"
}

#[tokio::test]
async fn agent_card_filter_and_acl_enforcement_agree_for_the_same_principal() {
    // The card filter evaluated the authenticated principal while the call
    // path evaluated `@external` (see `ApCoreAgentExecutor::build_context`:
    // apcore's `Context::child` derives `caller_id` from an empty `call_chain`
    // before `BuiltinACLCheck` runs, because `caller_id` names the calling
    // MODULE, not the principal). It also passed `ctx: None`, which makes
    // apcore's `check_conditions` return false unconditionally — so a rule
    // carrying a `conditions:` block was inert on the card path and live on
    // the call path.
    //
    // Under the ACL below that produced both failure directions at once: `u1`
    // was advertised `test.internal` (rule 2, which the enforcement path can
    // never match) and refused every call to it, while `test.echo` /
    // `test.guard` were callable (rule 3) but hidden, because rule 3's
    // condition could not be evaluated without a context.
    //
    // This test drives *both* surfaces with one ACL and asserts they agree.
    use apcore_kit::config::ACLRule;

    let rule = |callers: &[&str], targets: &[&str], effect: &str, conditions: Option<Value>| {
        let mut rule = ACLRule::new(
            callers.iter().map(|c| (*c).to_string()).collect(),
            targets.iter().map(|t| (*t).to_string()).collect(),
            effect,
        );
        rule.conditions = conditions;
        rule
    };
    let acl = ACL::new(
        vec![
            // 1. Two skills are off-limits to unauthenticated callers — which,
            //    on the enforcement path, is every caller.
            rule(
                &["@external"],
                &["test.internal", "test.slow"],
                "deny",
                None,
            ),
            // 2. A rule naming a principal by id. `callers:` matches the
            //    calling module, and a top-level call has none, so this rule
            //    is inert by design — and the card must not pretend otherwise.
            rule(&["u1"], &["test.internal"], "allow", None),
            // 3. Match the identity carried by the governed invocation context.
            rule(
                &["*"],
                &["*"],
                "allow",
                Some(json!({ "identity_types": ["test"] })),
            ),
        ],
        "deny",
        None,
    );
    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(governed_acl_entry(echo_registry(), acl)),
        APCoreA2AConfig::default(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    // The public card answers "what may anyone call". Nothing, here: rule 1
    // denies two skills to `@external` outright, and rule 3's `identity_types`
    // condition cannot match a caller with no identity, so the default `deny`
    // takes the rest. Before this became the contract, Python and TypeScript
    // published all four to any anonymous caller.
    assert!(
        public_skills(app.clone()).await.is_empty(),
        "the public card must not advertise what an anonymous caller cannot invoke"
    );

    let all_skills = ["test.echo", "test.guard", "test.internal", "test.slow"];
    for principal in ["good", "weak"] {
        let advertised = advertised_skills(app.clone(), principal).await;
        let mut callable: Vec<String> = vec![];
        for skill in all_skills {
            if is_callable(app.clone(), principal, skill).await {
                callable.push(skill.to_string());
            }
        }
        assert_eq!(
            advertised, callable,
            "the card filter and the ACL must agree for principal {principal}"
        );
    }

    // And the agreed-on answer is the right one: the trusted identity type
    // gets the two skills rule 3 allows and neither of the two rule 1 denies;
    // the untrusted one gets nothing.
    assert_eq!(
        advertised_skills(app.clone(), "good").await,
        vec!["test.echo".to_string(), "test.guard".to_string()],
    );
    assert!(advertised_skills(app, "weak").await.is_empty());
}

#[tokio::test]
async fn an_acl_approval_gate_hides_a_skill_from_the_public_card_only() {
    // apcore 0.28.0 (PROTOCOL_SPEC §6.1.6) lets an ACL rule require a human
    // without denying the call, and §6.9 composes that with the module
    // annotation by union. A skill the operator gated that way is not something
    // an anonymous caller can just call, so it leaves the public card exactly as
    // an annotated one does — and it stays on the extended card, because the
    // caller *is* authorized: the gate is a prompt they can satisfy, not a
    // refusal. The call itself then meets apcore's approval gate, which is what
    // `APPROVAL_PENDING` -> `input_required` already reports.
    //
    // The regression this pins is the fold: `ACL::check` collapses the two axes
    // and returns false for allow-with-approval, so a filter written against the
    // boolean would delete the skill from BOTH cards, reporting a refusal the
    // ACL never issued.
    use apcore_kit::config::{ACLRule, ApprovalRequirement};

    let mut guarded = ACLRule::new(vec!["*".into()], vec!["test.guard".into()], "allow");
    guarded.approval = Some(ApprovalRequirement::Required);
    let acl = ACL::new(
        vec![
            guarded,
            ACLRule::new(vec!["*".into()], vec!["*".into()], "allow"),
        ],
        "deny",
        None,
    );
    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(governed_acl_entry(echo_registry(), acl)),
        APCoreA2AConfig::default(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    let mut public = public_skills(app.clone()).await;
    public.sort();
    assert_eq!(
        public,
        vec![
            "test.echo".to_string(),
            "test.internal".to_string(),
            "test.slow".to_string()
        ],
        "an ACL-gated skill must leave the public card"
    );

    let mut extended = advertised_skills(app, "good").await;
    extended.sort();
    assert_eq!(
        extended,
        vec![
            "test.echo".to_string(),
            "test.guard".to_string(),
            "test.internal".to_string(),
            "test.slow".to_string()
        ],
        "the extended card must keep a skill the caller may reach behind a human"
    );
}

/// Use Kit's reserved system namespace, including the approval-gated controls.
fn system_namespace_registry() -> Arc<Registry> {
    let registry = Arc::new(Registry::new());
    registry
        .register_module("test.echo", Box::new(EchoModule))
        .expect("register echo module");
    apcore_kit::ops::register_sys_modules(
        &registry,
        apcore_kit::ops::RegisterSysModulesOptions {
            include_control: Some(true),
            ..Default::default()
        },
    )
    .expect("register Kit ops system modules");

    registry
}

fn system_namespace_entry(acl: ACL) -> Arc<apcore::entry::BoundEntry> {
    governed_acl_entry(system_namespace_registry(), acl)
}

/// Every `tracing` message emitted while `f` runs, joined by newline.
///
/// Uses `tracing::subscriber::set_default`, which is **thread-local** — not
/// `set_global_default` — so this cannot race the other tests in this binary,
/// and `#[tokio::test]` builds a current-thread runtime, so the emitting code
/// stays on the thread the guard covers. That is what makes asserting a log
/// line affordable here; without it srs FR-AGC-007 criterion 2 would be the one
/// requirement this crate states and never checks.
async fn captured_logs<F, T>(f: F) -> (T, String)
where
    F: std::future::Future<Output = T>,
{
    use std::sync::Mutex;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context as LayerContext, Layer, SubscriberExt};

    #[derive(Default)]
    struct Message(String);
    impl Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    struct Capture(Arc<Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: LayerContext<'_, S>) {
            let mut message = Message::default();
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::Registry::default().with(Capture(seen.clone()));
    let guard = tracing::subscriber::set_default(subscriber);
    let out = f.await;
    drop(guard);
    let text = seen.lock().unwrap().join("\n");
    (out, text)
}

fn system_ids(registry: &Registry) -> Vec<String> {
    let mut ids = registry.list(None, Some("system."), None);
    ids.sort();
    ids
}

fn allow_all_acl(targets: &str, effect: &str) -> apcore_kit::config::ACL {
    use apcore_kit::config::{ACLRule, ACL};
    ACL::new(
        vec![ACLRule::new(vec!["*".into()], vec![targets.into()], effect)],
        "allow",
        None,
    )
}

#[tokio::test]
async fn public_card_excludes_the_system_namespace_with_no_acl() {
    // srs FR-AGC-003 criteria 12 and 13 — the case both ACL-shaped rules leave
    // open. With no ACL the ACL predicates are empty and the annotation covers
    // only `system.control.*`, so without the namespace rule the read modules
    // would publish the deployment's module inventory and health to any
    // anonymous caller on the auth-exempt `/.well-known/` route. This crate
    // returned the card unfiltered in that state (`handlers.rs`: `let Some(acl)
    // = executor.acl() else { return card.clone() }`).
    let registry = system_namespace_registry();
    assert!(!system_ids(&registry).is_empty(), "precondition");

    let (app, _card) = build_app(
        BackendSource::Registry(registry),
        crate::remote_a2a_config(),
    )
    .await
    .expect("build app");

    assert_eq!(public_skills(app).await, vec!["test.echo".to_string()]);
}

#[tokio::test]
async fn public_card_excludes_the_system_namespace_even_when_the_acl_allows_it() {
    // The subtraction is unconditional, not a consequence of the ACL denying
    // them: an ACL that explicitly allows everything must not put them back.
    let entry = system_namespace_entry(allow_all_acl("*", "allow"));
    let executor = entry.executor();
    assert!(executor.governance_state().governed_assembly);

    let (app, _card) = build_app(BackendSource::BoundEntry(entry), APCoreA2AConfig::default())
        .await
        .expect("build app");

    assert_eq!(public_skills(app).await, vec!["test.echo".to_string()]);
}

#[tokio::test]
async fn extended_card_keeps_the_system_namespace() {
    // srs FR-AGC-004 criterion 11. The exclusion is a property of the public
    // card, not of the skill — an authenticated management agent the ACL permits
    // must still be able to discover the surface it may drive. The
    // `system.control.*` modules are present because `requires_approval` keeps a
    // skill on the extended card (criterion 2), so this also shows the two rules
    // composing rather than one masking the other.
    let registry = system_namespace_registry();
    let registered = system_ids(&registry);

    let entry = governed_acl_entry(registry, allow_all_acl("*", "allow"));
    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(entry),
        APCoreA2AConfig::default(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    let extended = advertised_skills(app, "good").await;
    for id in &registered {
        assert!(
            extended.contains(id),
            "the extended card must carry {id}, got {extended:?}"
        );
    }
    assert!(
        registered
            .iter()
            .any(|id| id.starts_with("system.control.")),
        "precondition: the Kit registry must include the write modules"
    );
    assert!(extended.contains(&"test.echo".to_string()));
}

#[tokio::test]
async fn a_bare_control_surface_remains_fail_closed() {
    let registry = system_namespace_registry();
    let mut config = apcore::GovernedConfig::default();
    config.authorizer = Some(Arc::new(apcore::DenyAllAuthorizer::new("denied")));
    config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let executor = Executor::in_memory_governed(registry.clone(), config);
    let entry = crate::fixture_remote_entry(registry, executor);
    let executor = entry.executor();
    assert!(!executor.governance_state().unprotected_control_surface);
    let error = executor
        .call("test.echo", json!({"message": "hello"}), None, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, apcore::ErrorCode::ACLDenied);

    let (built, logged) = captured_logs(build_app(
        BackendSource::BoundEntry(entry),
        APCoreA2AConfig::default(),
    ))
    .await;
    let (app, _card) = built.expect("fail-closed executor starts");
    assert!(!logged.contains("remain callable"), "{logged}");
    assert!(public_skills(app).await.is_empty());
}

#[tokio::test]
async fn a_gated_control_surface_does_not_warn() {
    // srs FR-AGC-007 criterion 3. A diagnostic that fires when the operator HAS
    // configured governance is one nobody reads.
    let entry = system_namespace_entry(allow_all_acl("*", "allow"));
    let executor = entry.executor();
    assert!(
        !executor.governance_state().unprotected_control_surface,
        "precondition: an ACL is attached and the gate is wired"
    );

    let (built, logged) = captured_logs(build_app(
        BackendSource::BoundEntry(entry),
        APCoreA2AConfig::default(),
    ))
    .await;
    let (_app, _card) = built.expect("build app");

    assert!(
        !logged.contains("remain callable"),
        "no control-surface warning was due; logged: {logged:?}"
    );
}

#[tokio::test]
async fn the_system_namespace_is_still_subject_to_the_acl_on_the_extended_card() {
    // Keeping the namespace off the public card must not exempt it from the ACL
    // on the surface where the ACL does apply.
    let entry = system_namespace_entry(allow_all_acl("system.*", "deny"));

    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(entry),
        APCoreA2AConfig::default(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    assert_eq!(
        advertised_skills(app, "good").await,
        vec!["test.echo".to_string()]
    );
}

#[tokio::test]
async fn sys_modules_true_actually_registers_the_system_modules() {
    // apcore-a2a#5: this crate passed `Config::default()` to
    // `register_sys_modules`, which reads `sys_modules.enabled` and returns an
    // empty context when it is absent — and `let _ =` swallowed the fact. So the
    // flag was a silent no-op, and the visibility rule above had nothing to act
    // on. Both are fixed together: repairing this alone is what would have
    // opened the hole.
    let registry = echo_registry();
    let config = APCoreA2AConfig {
        sys_modules: true,
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (app, _card) = build_app(BackendSource::Registry(registry.clone()), config)
        .await
        .expect("build app");

    let mut system: Vec<String> = registry.list(None, Some("system."), None);
    system.sort();
    assert!(
        !system.is_empty(),
        "sys_modules = true must register apcore's system.* modules"
    );
    assert!(system.iter().any(|id| id.starts_with("system.health.")));
    assert!(!system.iter().any(|id| id.starts_with("system.control.")));
    let response = send_to(app.clone(), "test.echo").await;
    assert_eq!(
        response["result"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
    let executor = crate::trusted_executor(registry, apcore::ExecutorSettings::default());
    let detail = executor
        .call(
            "system.health.module",
            json!({"module_id": "test.echo"}),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(detail["total_calls"], 1);
    assert_eq!(detail["error_count"], 0);
    assert_eq!(detail["status"], "healthy");

    // And none of them reaches the public card (srs FR-AGC-003 criterion 12).
    let public = public_skills(app).await;
    assert!(
        !public.iter().any(|id| id.starts_with("system.")),
        "registered system modules must stay off the public card, got {public:?}"
    );
}

#[tokio::test]
async fn sys_modules_false_registers_nothing() {
    // The other half of apcore-a2a#5: the flag was a no-op in BOTH directions,
    // and a suite that only ever asserts the `true` case cannot tell "off" from
    // "broken". The public card cannot carry this assertion — the namespace rule
    // would hide a leaked module anyway — so it is made against the registry.
    let registry = echo_registry();
    let (_app, _card) = build_app(
        BackendSource::Registry(registry.clone()),
        crate::remote_a2a_config(),
    )
    .await
    .expect("build app");

    assert!(
        !APCoreA2AConfig::default().sys_modules,
        "precondition: the default is opt-out"
    );
    assert!(
        system_ids(&registry).is_empty(),
        "sys_modules = false must register nothing, got {:?}",
        system_ids(&registry)
    );
}

#[tokio::test]
async fn agent_card_filter_does_not_re_drive_the_acl_audit_sink() {
    // `/.well-known/agent-card.json` is auth-exempt and card filtering reads
    // the governed authorizer's read-only visibility projection per skill. That
    // projection must not call the ACL's enforcement audit sink — a synchronous
    // `Fn(&AuditEntry)` that may write a file or a socket. Any anonymous client
    // could otherwise generate `skills.len()` governance entries per request at
    // arbitrary rate, all indistinguishable from real enforcement decisions.
    use apcore_kit::config::{ACLRule, AuditEntry, ACL};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let entries = Arc::new(AtomicUsize::new(0));
    let counter = entries.clone();
    let acl = ACL::new(
        vec![ACLRule::new(
            vec!["*".into()],
            vec!["test.echo".into()],
            "allow",
        )],
        "deny",
        Some(Arc::new(move |_: &AuditEntry| {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
    );
    let registry = echo_registry();
    let executor = governed_executor(registry.clone(), acl);

    let (app, _card) = build_app(
        BackendSource::BoundEntry(crate::fixture_remote_entry(registry, executor)),
        APCoreA2AConfig::default(),
    )
    .await
    .expect("build app");

    let fetch = |app: axum::Router| async move {
        let req = Request::builder()
            .uri("/.well-known/agent-card.json")
            .body(Body::empty())
            .unwrap();
        body_json(app.oneshot(req).await.unwrap()).await
    };

    let first = fetch(app.clone()).await;
    // Card filtering uses Core's visibility contract, which is a read-only
    // discovery projection. It must not create enforcement-audit entries, no
    // matter how many anonymous clients request the auth-exempt card.
    assert_eq!(
        entries.load(Ordering::SeqCst),
        0,
        "card discovery must not drive the ACL enforcement audit sink"
    );
    assert_eq!(first["skills"].as_array().map(Vec::len), Some(1));

    for _ in 0..20 {
        let card = fetch(app.clone()).await;
        assert_eq!(card["skills"], first["skills"], "cached card must match");
    }
    assert_eq!(
        entries.load(Ordering::SeqCst),
        0,
        "repeat discovery requests must not re-drive the audit sink"
    );
}

#[tokio::test]
async fn sys_modules_flag_builds_and_serves() {
    let cfg = APCoreA2AConfig {
        sys_modules: true,
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (router, _card) = build_app(BackendSource::Registry(echo_registry()), cfg)
        .await
        .expect("build app with sys_modules");
    let req = Request::builder()
        .uri("/.well-known/agent-card.json")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn tasks_get_unknown_is_task_not_found() {
    let (_status, resp) = post_rpc(
        build().await,
        json!({ "jsonrpc": "2.0", "id": "4", "method": "tasks/get", "params": { "id": "nope" } }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32001));
}

#[tokio::test]
async fn tasks_cancel_unknown_is_task_not_found_and_creates_nothing() {
    // `tasks/cancel` used to write unconditionally, so an unknown id became a
    // persisted CANCELED task — and `tasks/get` reported the same id as missing.
    // The two methods must agree on whether a task exists.
    let router = build().await;
    let (_status, resp) = post_rpc(
        router.clone(),
        json!({ "jsonrpc": "2.0", "id": "1", "method": "tasks/cancel", "params": { "id": "nope" } }),
    )
    .await;
    assert_eq!(resp["error"]["code"], json!(-32001));

    let (_status, after) = post_rpc(
        router,
        json!({ "jsonrpc": "2.0", "id": "2", "method": "tasks/get", "params": { "id": "nope" } }),
    )
    .await;
    assert_eq!(after["error"]["code"], json!(-32001));
}

#[tokio::test]
async fn tasks_cancel_on_completed_task_preserves_its_artifacts() {
    // Cancelling a COMPLETED task used to overwrite it with an empty CANCELED
    // task, destroying the tool output the caller was about to fetch.
    let router = build().await;
    let completed = send_to(router.clone(), "test.echo").await;
    let task_id = completed["result"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        completed["result"]["status"]["state"],
        json!("TASK_STATE_COMPLETED")
    );

    let (_status, cancel) = post_rpc(
        router.clone(),
        json!({ "jsonrpc": "2.0", "id": "2", "method": "tasks/cancel", "params": { "id": task_id } }),
    )
    .await;
    // srs FR-TSK-005: terminal states are not cancelable.
    assert_eq!(cancel["error"]["code"], json!(-32002));
    assert!(cancel["error"]["message"]
        .as_str()
        .unwrap()
        .contains("TASK_STATE_COMPLETED"));

    let (_status, fetched) = post_rpc(
        router,
        json!({ "jsonrpc": "2.0", "id": "3", "method": "tasks/get", "params": { "id": task_id } }),
    )
    .await;
    let task = &fetched["result"];
    assert_eq!(task["status"]["state"], json!("TASK_STATE_COMPLETED"));
    assert_eq!(
        task["artifacts"].as_array().map(Vec::len),
        Some(1),
        "the completed task's artifact must survive a late cancel"
    );
}

#[tokio::test]
async fn tasks_cancel_succeeds_while_the_task_is_in_flight() {
    // The guarded handler must still cancel from a non-terminal state.
    let router = build().await;
    let sending = tokio::spawn({
        let router = router.clone();
        async move { send_to(router, "test.slow").await }
    });

    let task_id = await_in_flight_task_id(router.clone()).await;

    let (_status, cancel) = post_rpc(
        router,
        json!({ "jsonrpc": "2.0", "id": "2", "method": "tasks/cancel", "params": { "id": task_id } }),
    )
    .await;
    assert!(
        cancel.get("error").is_none(),
        "unexpected error: {cancel:?}"
    );
    assert_eq!(
        cancel["result"]["status"]["state"],
        json!("TASK_STATE_CANCELED")
    );
    assert_eq!(
        cancel["result"]["status"]["message"]["parts"][0]["text"],
        json!("Canceled by client")
    );
    let _ = sending.await;
}

async fn build_explorer() -> axum::Router {
    let cfg = APCoreA2AConfig {
        explorer: true,
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (router, _card) = build_app(BackendSource::Registry(echo_registry()), cfg)
        .await
        .expect("build explorer app");
    router
}

#[tokio::test]
async fn explorer_serves_html_and_card() {
    let router = build_explorer().await;
    // UI page.
    let html_req = Request::builder()
        .uri("/explorer")
        .body(Body::empty())
        .unwrap();
    let html_resp = router.clone().oneshot(html_req).await.unwrap();
    assert_eq!(html_resp.status(), StatusCode::OK);
    let bytes = to_bytes(html_resp.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("<html"));

    // Explorer agent card with per-skill input schemas.
    let card_req = Request::builder()
        .uri("/explorer/agent-card")
        .body(Body::empty())
        .unwrap();
    let card_resp = router.oneshot(card_req).await.unwrap();
    assert_eq!(card_resp.status(), StatusCode::OK);
    let card = body_json(card_resp).await;
    assert_eq!(card["_inputSchemas"]["test.echo"]["type"], json!("object"));
    assert_eq!(card["_rpcPath"], "/");
}

#[tokio::test]
async fn explorer_card_points_to_the_rpc_route_under_a_nested_mount() {
    use apcore_kit::a2a::{
        A2AServerFactory, ApCoreAgentExecutor, CreateOptions, PartConverter, SchemaConverter,
    };

    let registry = echo_registry();
    let entry = governed_acl_entry(registry.clone(), allow_all_acl("*", "allow"));
    let agent = Arc::new(
        ApCoreAgentExecutor::new(
            Arc::clone(entry.executor()),
            PartConverter::new(SchemaConverter::new()),
            300,
        )
        .with_bound_entry(entry),
    );
    let options = CreateOptions::new(agent, "agent", "Test agent", "0.1", "http://localhost")
        .with_explorer(true, "/dev/explorer")
        .with_auth(Arc::new(crate::A2AFixtureAuthenticator));
    let (server, _) = A2AServerFactory::new().create(&registry, options).unwrap();
    for (mount, rpc_path) in [
        ("/gateway", "/gateway"),
        ("/gateway/", "/gateway/"),
        ("/{tenant}", "/gateway"),
    ] {
        let router = axum::Router::new().nest(mount, server.clone());
        let request = Request::get("/gateway/dev/explorer/agent-card?ignored=yes")
            .body(Body::empty())
            .unwrap();
        let card = body_json(router.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(card["_rpcPath"], rpc_path);

        let request = Request::post(card["_rpcPath"].as_str().unwrap())
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"GetExtendedAgentCard"}"#,
            ))
            .unwrap();
        assert_eq!(
            router.oneshot(request).await.unwrap().status(),
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn push_config_set_get_delete() {
    let router = build().await;
    // The three push-config methods are task-addressed and now require the
    // caller to own the task, so the id has to be a real one.
    let task_id = send_to(router.clone(), "test.echo").await["result"]["id"]
        .as_str()
        .expect("task id")
        .to_string();
    let cfg = json!({ "url": "https://hook.example.com/n", "token": "t1" });

    let (_s, set) = post_rpc(
        router.clone(),
        json!({"jsonrpc":"2.0","id":"1","method":"tasks/pushNotificationConfig/set",
               "params":{"id":task_id,"pushNotificationConfig":cfg}}),
    )
    .await;
    assert_eq!(
        set["result"]["pushNotificationConfig"]["url"],
        json!("https://hook.example.com/n")
    );

    let (_s, got) = post_rpc(
        router.clone(),
        json!({"jsonrpc":"2.0","id":"2","method":"tasks/pushNotificationConfig/get","params":{"id":task_id}}),
    )
    .await;
    assert_eq!(
        got["result"]["pushNotificationConfig"]["token"],
        json!("t1")
    );

    let (_s, _del) = post_rpc(
        router.clone(),
        json!({"jsonrpc":"2.0","id":"3","method":"tasks/pushNotificationConfig/delete","params":{"id":task_id}}),
    )
    .await;
    let (_s, after) = post_rpc(
        router,
        json!({"jsonrpc":"2.0","id":"4","method":"tasks/pushNotificationConfig/get","params":{"id":task_id}}),
    )
    .await;
    assert_eq!(after["error"]["code"], json!(-32001));
}

#[tokio::test]
async fn push_config_is_scoped_to_the_authenticated_principal() {
    // `tasks/pushNotificationConfig/*` bypassed the ownership check entirely,
    // so a principal holding another's task id could point its terminal
    // `statusUpdate` at an attacker-controlled webhook (`/set`) or silently
    // suppress the owner's notifications (`/delete`). Only UUIDv4 task ids
    // stood in the way.
    let app = build_with_auth().await;

    let task_id = post_rpc_as(
        app.clone(),
        "good",
        json!({
            "jsonrpc": "2.0", "id": "1", "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": {} }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await["result"]["id"]
        .as_str()
        .expect("task id")
        .to_string();

    // u1 owns it and may configure it.
    let mine = post_rpc_as(
        app.clone(),
        "good",
        json!({"jsonrpc":"2.0","id":"2","method":"tasks/pushNotificationConfig/set",
               "params":{"id":task_id,"pushNotificationConfig":{"url":"https://ok.example/n"}}}),
    )
    .await;
    assert_eq!(
        mine["result"]["pushNotificationConfig"]["url"],
        json!("https://ok.example/n")
    );

    // u2 holding the same id reaches none of the three, and the id's existence
    // is not disclosed.
    for (id, method, params) in [
        (
            "3",
            "tasks/pushNotificationConfig/set",
            json!({"id":task_id,"pushNotificationConfig":{"url":"https://attacker.example/n"}}),
        ),
        (
            "4",
            "tasks/pushNotificationConfig/get",
            json!({"id":task_id}),
        ),
        (
            "5",
            "tasks/pushNotificationConfig/delete",
            json!({"id":task_id}),
        ),
    ] {
        let stolen = post_rpc_as(
            app.clone(),
            "other",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )
        .await;
        assert_eq!(
            stolen["error"]["code"],
            json!(-32001),
            "{method}: {stolen:?}"
        );
    }

    // The owner's config is intact: neither overwritten nor deleted.
    let after = post_rpc_as(
        app,
        "good",
        json!({"jsonrpc":"2.0","id":"6","method":"tasks/pushNotificationConfig/get","params":{"id":task_id}}),
    )
    .await;
    assert_eq!(
        after["result"]["pushNotificationConfig"]["url"],
        json!("https://ok.example/n")
    );
}

#[tokio::test]
async fn push_notification_delivered_to_webhook() {
    use axum::routing::post as axum_post;

    // Spin up a webhook receiver on an ephemeral port.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(4);
    let receiver = axum::Router::new().route(
        "/hook",
        axum_post(move |axum::Json(body): axum::Json<Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(body).await;
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, receiver).await.unwrap();
    });
    let webhook_url = format!("http://{addr}/hook");

    // Start a real long-running task, register a webhook for it, then cancel it:
    // tasks/cancel emits the terminal CANCELED status, which is delivered to the
    // webhook. (tasks/cancel no longer accepts an arbitrary id, so the task has
    // to exist first.)
    let app = build().await;
    let sending = tokio::spawn({
        let app = app.clone();
        async move { send_to(app, "test.slow").await }
    });
    let task_id = await_in_flight_task_id(app.clone()).await;

    let (_s, _set) = post_rpc(
        app.clone(),
        json!({"jsonrpc":"2.0","id":"1","method":"tasks/pushNotificationConfig/set",
               "params":{"id":task_id,"pushNotificationConfig":{"url":webhook_url}}}),
    )
    .await;

    let (_s, _cancel) = post_rpc(
        app,
        json!({"jsonrpc":"2.0","id":"2","method":"tasks/cancel","params":{"id":task_id}}),
    )
    .await;

    let received = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("webhook delivery timed out")
        .expect("channel closed");
    assert_eq!(
        received["statusUpdate"]["status"]["state"],
        json!("TASK_STATE_CANCELED")
    );
    assert_eq!(received["statusUpdate"]["taskId"], json!(task_id));
    let _ = sending.await;
}

#[tokio::test]
async fn a2a_v1_webhooks_deliver_authenticated_stream_responses() {
    use apcore_kit::a2a::PushNotificationPolicy;
    use axum::{http::HeaderMap, routing::post};

    let (events, mut received) = tokio::sync::mpsc::channel(20);
    let receiver = axum::Router::new().route(
        "/webhook",
        post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let events = events.clone();
            async move {
                let event = serde_json::from_slice::<a2a_protocol::StreamResponse>(&body).unwrap();
                events.send((headers, event)).await.unwrap();
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let sink = tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
    let config = APCoreA2AConfig {
        push_notifications: Some(PushNotificationPolicy::new([&origin]).unwrap()),
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(echo_registry()),
        config,
        Some(Arc::new(TestAuth)),
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_url = format!("http://{}", listener.local_addr().unwrap());
    let agent = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    let card: Value = client
        .get(format!("{agent_url}/.well-known/agent-card.json"))
        .header("a2a-version", "1.0")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(card["capabilities"]["pushNotifications"], true);

    let mut params = versioned_send("test.echo", "hook-context", true);
    let config = json!({
        "url": format!("{origin}/webhook"),
        "token": "session-token",
        "authentication": {"scheme":"Bearer", "credentials":"webhook-credential"}
    });
    params["configuration"]["taskPushNotificationConfig"] = config.clone();
    let rpc = |method: &str, params: Value| {
        client
            .post(&agent_url)
            .header("a2a-version", "1.0")
            .json(&json!({"jsonrpc":"2.0","id":"hook","method":method,"params":params}))
    };
    let reply: Value = rpc("SendMessage", params)
        .bearer_auth("good")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = reply["result"]["task"]["id"]
        .as_str()
        .expect("submitted task");
    let mut artifact = false;
    let mut completed = false;
    for _ in 0..3 {
        let (headers, event) = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(headers["content-type"], "application/a2a+json");
        assert_eq!(headers["authorization"], "Bearer webhook-credential");
        assert_eq!(headers["x-a2a-notification-token"], "session-token");
        match event {
            a2a_protocol::StreamResponse::Task(task) => assert_eq!(task.id, id),
            a2a_protocol::StreamResponse::ArtifactUpdate(update) => {
                assert_eq!(update.task_id, id);
                artifact = true;
            }
            a2a_protocol::StreamResponse::StatusUpdate(update) => {
                assert_eq!(update.task_id, id);
                completed = update.status.state == a2a_protocol::TaskState::Completed;
            }
            other => panic!("unexpected webhook event: {other:?}"),
        }
    }
    assert!(artifact && completed);
    let result: Value = rpc("ListTaskPushNotificationConfigs", json!({"taskId":id}))
        .bearer_auth("other")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["error"]["code"], -32001);

    let mut params = versioned_send("test.echo", "streaming-webhook", false);
    params["configuration"]["taskPushNotificationConfig"] = config;
    let streaming = rpc("SendStreamingMessage", params)
        .bearer_auth("good")
        .send()
        .await
        .unwrap();
    assert!(streaming.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert!(streaming
        .text()
        .await
        .unwrap()
        .contains("TASK_STATE_COMPLETED"));
    let mut states = Vec::new();
    for _ in 0..5 {
        let (headers, event) = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(headers["content-type"], "application/a2a+json");
        if let a2a_protocol::StreamResponse::StatusUpdate(update) = event {
            assert_eq!(update.context_id, "streaming-webhook");
            states.push(update.status.state);
        }
    }
    assert!(states.contains(&a2a_protocol::TaskState::Working));
    assert!(states.contains(&a2a_protocol::TaskState::Completed));
    agent.abort();
    sink.abort();
}

#[tokio::test]
async fn a2a_v1_webhook_configs_paginate_and_delete_idempotently() {
    use apcore_kit::a2a::PushNotificationPolicy;

    let config = APCoreA2AConfig {
        push_notifications: Some(PushNotificationPolicy::new(["https://hooks.example"]).unwrap()),
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(echo_registry()),
        config,
        Some(Arc::new(TestAuth)),
    )
    .await
    .unwrap();
    let task = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "task",
        "SendMessage",
        versioned_send("test.echo", "configs", false),
    )
    .await;
    let task = task["result"]["task"]["id"].as_str().unwrap();
    for id in ["b", "a"] {
        let result = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "add",
            "CreateTaskPushNotificationConfig",
            json!({"taskId":task,"id":id,"url":format!("https://hooks.example/{id}") }),
        )
        .await;
        let cfg: a2a_protocol::TaskPushNotificationConfig =
            serde_json::from_value(result["result"].clone()).unwrap();
        assert_eq!(cfg.id.as_deref(), Some(id));
        assert_eq!(cfg.task_id, task);
    }
    let rejected = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "blocked",
        "CreateTaskPushNotificationConfig",
        json!({"taskId":task,"url":"https://hooks.example.evil.test/webhook"}),
    )
    .await;
    assert_eq!(rejected["error"]["code"], -32602);
    let page = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "page",
        "ListTaskPushNotificationConfigs",
        json!({"taskId":task,"pageSize":1}),
    )
    .await;
    let page: a2a_protocol::ListTaskPushNotificationConfigsResponse =
        serde_json::from_value(page["result"].clone()).unwrap();
    assert_eq!(page.configs[0].id.as_deref(), Some("a"));
    let page = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "page2",
        "ListTaskPushNotificationConfigs",
        json!({"taskId":task,"pageSize":1,"pageToken":page.next_page_token.unwrap()}),
    )
    .await;
    assert_eq!(page["result"]["configs"][0]["id"], "b");
    let denied = versioned_rpc(
        &app,
        "Bearer other",
        Some("1.0"),
        "get",
        "GetTaskPushNotificationConfig",
        json!({"taskId":task,"id":"a"}),
    )
    .await;
    assert_eq!(denied["error"]["code"], -32001);
    for _ in 0..2 {
        let deleted = versioned_rpc(
            &app,
            "Bearer good",
            Some("1.0"),
            "delete",
            "DeleteTaskPushNotificationConfig",
            json!({"taskId":task,"id":"a"}),
        )
        .await;
        assert_eq!(deleted["result"], json!({}));
    }
    let missing = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "missing",
        "GetTaskPushNotificationConfig",
        json!({"taskId":task,"id":"a"}),
    )
    .await;
    assert_eq!(missing["error"]["code"], -32001);
}

#[tokio::test]
async fn a2a_v1_webhook_redirect_and_stale_retry_are_suppressed() {
    use apcore_kit::a2a::PushNotificationPolicy;
    use axum::{http::header, routing::post};

    let (observed, mut observed_rx) = tokio::sync::mpsc::channel(10);
    let retry = observed.clone();
    let redirect = observed.clone();
    let receiver = axum::Router::new()
        .route(
            "/redirect",
            post(move || {
                let observed = redirect.clone();
                async move {
                    observed.send("redirect").await.unwrap();
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/unexpected")],
                    )
                }
            }),
        )
        .route(
            "/retry",
            post(move || {
                let observed = retry.clone();
                async move {
                    observed.send("retry").await.unwrap();
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .route(
            "/unexpected",
            post(move || {
                let observed = observed.clone();
                async move {
                    observed.send("unexpected").await.unwrap();
                    StatusCode::OK
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let sink = tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
    let config = APCoreA2AConfig {
        push_notifications: Some(PushNotificationPolicy::new([&origin]).unwrap()),
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(echo_registry()),
        config,
        Some(Arc::new(TestAuth)),
    )
    .await
    .unwrap();
    let version = Some("1.0");
    let bearer = "Bearer good";
    let start = versioned_rpc(
        &app,
        bearer,
        version,
        "job",
        "SendMessage",
        versioned_send("test.slow", "redirect", true),
    )
    .await;
    let id = start["result"]["task"]["id"].as_str().unwrap();
    let redirect = json!({"taskId":id,"id":"redirect", "url":format!("{origin}/redirect")});
    let retry = json!({"taskId":id,"id":"retry", "url":format!("{origin}/retry")});
    for config in [&redirect, &retry] {
        let response = versioned_rpc(
            &app,
            bearer,
            version,
            "create",
            "CreateTaskPushNotificationConfig",
            config.clone(),
        )
        .await;
        assert_eq!(response["result"], *config);
    }
    let canceled = versioned_rpc(
        &app,
        bearer,
        version,
        "cancel",
        "CancelTask",
        json!({"id":id}),
    )
    .await;
    assert_eq!(canceled["result"]["status"]["state"], "TASK_STATE_CANCELED");
    let mut first = Vec::new();
    for _ in 0..2 {
        first.push(
            tokio::time::timeout(Duration::from_secs(3), observed_rx.recv())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    first.sort_unstable();
    assert_eq!(first, ["redirect", "retry"]);
    let removed = versioned_rpc(
        &app,
        bearer,
        version,
        "delete",
        "DeleteTaskPushNotificationConfig",
        json!({"taskId":id,"id":"retry"}),
    )
    .await;
    assert_eq!(removed["result"], json!({}));
    let replaced = versioned_rpc(
        &app,
        bearer,
        version,
        "recreate",
        "CreateTaskPushNotificationConfig",
        retry.clone(),
    )
    .await;
    assert_eq!(replaced["result"], retry);
    assert!(
        tokio::time::timeout(Duration::from_millis(1300), observed_rx.recv())
            .await
            .is_err()
    );
    sink.abort();
}

/// Build a server over caller-supplied stores.
///
/// Calling this twice with the same `Arc` stores models a **restart**: the
/// stores survive, the server around them is rebuilt from scratch.
async fn build_with_stores(
    task_store: Arc<dyn apcore_kit::a2a::TaskStore>,
    push_config_store: Arc<dyn apcore_kit::a2a::PushConfigStore>,
) -> axum::Router {
    let registry = echo_registry();
    let entry = governed_acl_entry(registry.clone(), allow_all_acl("*", "allow"));
    let agent_executor = Arc::new(
        apcore_kit::a2a::ApCoreAgentExecutor::new(
            Arc::clone(entry.executor()),
            apcore_kit::a2a::PartConverter::new(apcore_kit::a2a::SchemaConverter::new()),
            300,
        )
        .with_bound_entry(entry),
    );
    let opts = apcore_kit::a2a::CreateOptions::new(
        agent_executor,
        "test-agent",
        "test agent",
        "0.0.0",
        "http://localhost:8000",
    )
    .with_task_store(task_store)
    .with_push_config_store(push_config_store)
    .with_auth(Arc::new(TestAuth));
    let (router, _card) = apcore_kit::a2a::A2AServerFactory::new()
        .create(&registry, opts)
        .unwrap();
    router
}

/// Submit a task as `bearer` and return its id.
async fn send_as(router: axum::Router, bearer: &str) -> String {
    let result = post_rpc_as(
        router,
        bearer,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "message/send",
            "params": {
                "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "data": { "hello": "world" } }] },
                "metadata": { "skillId": "test.echo" }
            }
        }),
    )
    .await;
    result["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("send failed: {result}"))
        .to_string()
}

#[tokio::test]
async fn a_persistent_store_keeps_task_isolation_across_a_restart() {
    // Ownership used to live in a process-memory map beside the store, so a
    // consumer-supplied persistent store came back from a restart holding
    // tasks that no longer had a recorded owner — and `is_owned_by` fails
    // closed, which made every one of them permanently unreachable to its
    // genuine owner (`tasks/get` -32001, `ListTasks` []). Owner now lives in
    // the store, so a restart preserves both halves: the owner still reaches
    // its tasks, and nobody else does.
    let tasks: Arc<dyn apcore_kit::a2a::TaskStore> =
        Arc::new(apcore_kit::a2a::InMemoryTaskStore::new());
    let push: Arc<dyn apcore_kit::a2a::PushConfigStore> =
        Arc::new(apcore_kit::a2a::InMemoryPushConfigStore::new());

    let task_id = send_as(build_with_stores(tasks.clone(), push.clone()).await, "good").await;

    // Restart: same stores, a brand-new server that never saw the submission.
    let restarted = || build_with_stores(tasks.clone(), push.clone());

    let owner_get = post_rpc_as(
        restarted().await,
        "good",
        json!({"jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": task_id}}),
    )
    .await;
    assert_eq!(
        owner_get["result"]["id"].as_str(),
        Some(task_id.as_str()),
        "the owner must still reach its task after a restart, got {owner_get}"
    );

    let owner_list = post_rpc_as(
        restarted().await,
        "good",
        json!({"jsonrpc": "2.0", "id": 3, "method": "ListTasks", "params": {}}),
    )
    .await;
    let listed: Vec<&str> = owner_list["result"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec![task_id.as_str()]);

    // Isolation survives the restart too: another principal still sees nothing.
    let other_get = post_rpc_as(
        restarted().await,
        "other",
        json!({"jsonrpc": "2.0", "id": 4, "method": "tasks/get", "params": {"id": task_id}}),
    )
    .await;
    assert_eq!(other_get["error"]["code"], -32001);

    let other_list = post_rpc_as(
        restarted().await,
        "other",
        json!({"jsonrpc": "2.0", "id": 5, "method": "ListTasks", "params": {}}),
    )
    .await;
    assert_eq!(other_list["result"]["tasks"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_persistent_push_config_store_keeps_its_scoping_across_a_restart() {
    // Push configs used to live in the server's own state, so a persistent
    // TaskStore restored tasks after a restart while their delivery targets
    // evaporated. A separate PushConfigStore lets both come back together —
    // still scoped to their owner.
    let tasks: Arc<dyn apcore_kit::a2a::TaskStore> =
        Arc::new(apcore_kit::a2a::InMemoryTaskStore::new());
    let push: Arc<dyn apcore_kit::a2a::PushConfigStore> =
        Arc::new(apcore_kit::a2a::InMemoryPushConfigStore::new());

    let task_id = send_as(build_with_stores(tasks.clone(), push.clone()).await, "good").await;
    let set = post_rpc_as(
        build_with_stores(tasks.clone(), push.clone()).await,
        "good",
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tasks/pushNotificationConfig/set",
            "params": {"id": task_id, "pushNotificationConfig": {"url": "https://hook.example/x"}}
        }),
    )
    .await;
    assert!(set["error"].is_null(), "set failed: {set}");

    // Restart.
    let owner_get = post_rpc_as(
        build_with_stores(tasks.clone(), push.clone()).await,
        "good",
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tasks/pushNotificationConfig/get",
            "params": {"id": task_id}
        }),
    )
    .await;
    assert_eq!(
        owner_get["result"]["pushNotificationConfig"]["url"],
        "https://hook.example/x"
    );

    // Another principal still cannot read — or redirect — the owner's webhook.
    let other_get = post_rpc_as(
        build_with_stores(tasks.clone(), push.clone()).await,
        "other",
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tasks/pushNotificationConfig/get",
            "params": {"id": task_id}
        }),
    )
    .await;
    assert_eq!(other_get["error"]["code"], -32001);
}

// ---------------------------------------------------------------------------
// Agent Card visibility (srs FR-AGC-003 / FR-AGC-004 / FR-AGC-006)
// ---------------------------------------------------------------------------

/// A module the operator has gated behind human approval.
struct ApprovalGatedModule;

#[async_trait]
impl Module for ApprovalGatedModule {
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn description(&self) -> &str {
        "Deletes a user"
    }
    fn annotations(&self) -> apcore::module::ModuleAnnotations {
        apcore::module::ModuleAnnotations {
            requires_approval: true,
            destructive: true,
            ..Default::default()
        }
    }
    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(inputs)
    }
}

fn gated_registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry
        .register_module("test.echo", Box::new(EchoModule))
        .expect("register echo module");
    registry
        .register_module("admin.users.delete", Box::new(ApprovalGatedModule))
        .expect("register gated module");
    Arc::new(registry)
}

#[tokio::test]
async fn public_card_withholds_approval_gated_skills_even_without_an_acl() {
    // srs FR-AGC-003 criterion 7. An approval gate is an operator saying "a
    // human decides each of these", which is not something to advertise to
    // anonymous callers — and withholding it is what leaves the extended card
    // with something to carry.
    let (app, _card) = build_app(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
    )
    .await
    .expect("build app");

    assert_eq!(public_skills(app).await, vec!["test.echo".to_string()]);
}

#[tokio::test]
async fn extended_card_restores_approval_gated_skills_for_an_authenticated_caller() {
    // srs FR-AGC-004 criterion 2 and criterion 9: the extended card is not a
    // copy of the public one. Python used to return `CopyFrom(base_card)` and
    // this crate did not route the endpoint at all.
    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    let public = public_skills(app.clone()).await;
    let mut extended = advertised_skills(app, "good").await;
    extended.sort();
    assert_eq!(public, vec!["test.echo".to_string()]);
    assert_eq!(
        extended,
        vec!["admin.users.delete".to_string(), "test.echo".to_string()]
    );
    assert_ne!(public, extended, "the extended card must not be a copy");
}

#[tokio::test]
async fn extended_card_capability_and_endpoint_agree() {
    // srs FR-AGC-006. Advertising a capability this crate does not serve is
    // worse than not advertising it: a client cannot tell "no extra skills
    // exist" from "this server is broken".
    let missing_auth = apcore_kit::a2a::build_app(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
    )
    .await;
    assert!(
        matches!(missing_auth, Err(apcore_kit::a2a::APCoreA2AError::Config(message))
        if message.contains("Authenticator"))
    );

    let (app, card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");
    assert!(card.capabilities.extended_agent_card);

    // Advertised, so the RPC method a client is entitled to call answers.
    let rpc = post_rpc_as(
        app,
        "good",
        json!({"jsonrpc": "2.0", "id": 1, "method": "GetExtendedAgentCard", "params": {}}),
    )
    .await;
    assert_eq!(skill_ids(&rpc["result"]).len(), 2);
}

#[tokio::test]
async fn behavioral_annotations_reach_the_agent_card_as_namespaced_tags() {
    // srs FR-SKL-004. Before this, a caller could construct a call to
    // `admin.users.delete` from the card and had nothing on the card telling it
    // the call was destructive.
    let (app, _card) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::Registry(gated_registry()),
        crate::remote_a2a_config(),
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("build app with auth");

    let req = Request::builder()
        .uri("/agent/authenticatedExtendedCard")
        .header("authorization", "Bearer good")
        .body(Body::empty())
        .unwrap();
    let card = body_json(app.oneshot(req).await.unwrap()).await;
    let gated = card["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!("admin.users.delete"))
        .expect("gated skill on the extended card");
    let tags: Vec<&str> = gated["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    // Fixed order, and only the flags that are actually set.
    assert_eq!(tags, vec!["apcore:destructive", "apcore:requires-approval"]);
    assert!(!tags.contains(&"apcore:readonly"));
    assert!(!tags.contains(&"apcore:idempotent"));
}

// ---------------------------------------------------------------------------
// Bind address (apcore-a2a-rust#2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_agent_card_url_is_derived_from_host_and_port_when_unset() {
    // `url` is what the card publishes; `host`/`port` are what the server
    // binds. Conflating them is what let a scheme-less `url` silently bind
    // 0.0.0.0:8000. An empty `url` means "derive", as Python documents.
    let config = APCoreA2AConfig {
        host: "127.0.0.1".to_string(),
        port: 18999,
        url: String::new(),
        governance: Some(crate::remote_a2a_governance()),
        ..Default::default()
    };
    let (_app, card) = build_app(BackendSource::Registry(echo_registry()), config)
        .await
        .expect("build app");
    assert_eq!(
        card.supported_interfaces[0].url, "http://127.0.0.1:18999",
        "the published endpoint must be resolvable"
    );
}

#[tokio::test]
async fn a_loopback_bind_is_never_widened_to_every_interface() {
    // The old code split `url` on "://" and fell back to 0.0.0.0:8000, so a
    // scheme-less loopback value published every skill on every interface with
    // nothing logged. `host`/`port` are typed, so that is not expressible: the
    // card's `url` can say anything at all without moving the bind.
    let config = APCoreA2AConfig {
        host: "127.0.0.1".to_string(),
        port: 18999,
        // Deliberately the shape that used to trigger the fallback.
        url: "127.0.0.1:18999".to_string(),
        ..Default::default()
    };
    let addr: String = apcore_kit::a2a::bind_addr(&config).expect("bind address");
    assert_eq!(addr, "127.0.0.1:18999");
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    let bound = listener.local_addr().unwrap();
    assert_eq!(bound.ip().to_string(), "127.0.0.1");
    assert_eq!(bound.port(), 18999);
    assert!(!bound.ip().is_unspecified(), "must never become 0.0.0.0");
}

#[tokio::test]
async fn a2a_sdk_version_can_be_selected_in_the_query() {
    let app = build_with_auth().await;
    let request = |header: Option<&str>| {
        let mut request = Request::post("/?A2A-Version=1.0")
            .header("content-type", "application/json")
            .header("authorization", "Bearer good");
        if let Some(header) = header {
            request = request.header("a2a-version", header);
        }
        request
            .body(Body::from(
                json!({
                    "jsonrpc":"2.0", "id":1, "method":"ListTasks", "params": {"status": ""}
                })
                .to_string(),
            ))
            .unwrap()
    };
    let result = body_json(app.clone().oneshot(request(None)).await.unwrap()).await;
    let page: a2a_protocol::ListTasksResponse =
        serde_json::from_value(result["result"].clone()).unwrap();
    assert_eq!(page.page_size, 50);
    assert!(page.tasks.is_empty());
    let conflict = body_json(app.oneshot(request(Some("0.3"))).await.unwrap()).await;
    assert_eq!(conflict["error"]["code"], -32009);
}

fn remote_public_bound_entry() -> Arc<apcore::entry::BoundEntry> {
    use apcore::audit::InMemoryAuditSink;
    use apcore::entry::{AuditDeclaration, EntryAccessMode, EntrySpec, PublicCatalogueState};
    use apcore::module::ModuleAnnotations;
    use apcore::registry::ModuleDescriptor;

    struct ReadOnlyEcho;

    #[async_trait]
    impl Module for ReadOnlyEcho {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "Read-only echo for public entry tests"
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                readonly: true,
                open_world: false,
                ..Default::default()
            }
        }
        async fn execute(
            &self,
            inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, ModuleError> {
            Ok(inputs)
        }
    }

    let registry = Arc::new(Registry::new());
    let descriptor: ModuleDescriptor = serde_json::from_value(json!({
        "module_id": "test.echo",
        "description": "Read-only echo",
        "input_schema": {"type": "object"},
        "output_schema": {"type": "object"}
    }))
    .unwrap();
    let mut descriptor = descriptor;
    descriptor.annotations = Some(ModuleAnnotations {
        readonly: true,
        open_world: false,
        ..Default::default()
    });
    registry
        .register("test.echo", Box::new(ReadOnlyEcho), descriptor)
        .unwrap();
    let spec = EntrySpec {
        entry_id: Some("a2a-bound-entry".into()),
        mode: EntryAccessMode::Public,
        remote: true,
        audit: AuditDeclaration::BestEffort,
        sink_present: true,
        public_catalogue_state: PublicCatalogueState::ExactPublicReadonly,
        public_open_world: Some(false),
        allowed_targets: Some(vec!["test.echo".into()]),
        ..EntrySpec::default()
    };
    let sink = Arc::new(InMemoryAuditSink::new(true, None));
    Arc::new(
        apcore::entry::compile_bound_entry(
            registry,
            &spec,
            None,
            Some(sink as Arc<dyn apcore::AuditSink>),
            std::collections::HashMap::new(),
        )
        .expect("public bound entry compiles"),
    )
}

#[tokio::test]
async fn public_mode_is_rejected_without_transport_budgets_and_projection() {
    let entry = remote_public_bound_entry();
    assert!(entry.remote_governance_ready());
    let result = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(entry),
        APCoreA2AConfig::default(),
        Some(Arc::new(TestAuth)),
    )
    .await;
    assert!(
        matches!(result, Err(apcore_kit::a2a::APCoreA2AError::Config(message))
        if message.contains("Authorized or HostManaged"))
    );
}

#[tokio::test]
async fn network_serving_accepts_a_remote_bound_entry() {
    let entry = governed_acl_entry(echo_registry(), allow_all_acl("*", "allow"));
    assert!(entry.executor().remote_governance_ready());
    let config = APCoreA2AConfig {
        host: "127.0.0.1".into(),
        port: 0,
        url: String::new(),
        ..Default::default()
    };
    let task = tokio::spawn(apcore_kit::a2a::async_serve_with_auth(
        BackendSource::BoundEntry(entry),
        config,
        Some(Arc::new(TestAuth)),
    ));
    tokio::time::sleep(Duration::from_millis(120)).await;
    if task.is_finished() {
        let result = task.await.unwrap();
        panic!("remote BoundEntry must be network-serveable, got {result:?}");
    }
    task.abort();
}

#[tokio::test]
async fn closing_a_bound_entry_stops_new_a2a_requests() {
    let entry = governed_acl_entry(echo_registry(), allow_all_acl("*", "allow"));
    let (app, _) = apcore_kit::a2a::build_app_with_auth(
        BackendSource::BoundEntry(Arc::clone(&entry)),
        APCoreA2AConfig {
            url: "http://localhost:8000".into(),
            ..Default::default()
        },
        Some(Arc::new(TestAuth)),
    )
    .await
    .expect("bound entry builds a router");

    let completed = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "before-close",
        "SendMessage",
        versioned_send("test.echo", "before-close", false),
    )
    .await;
    assert_eq!(
        completed["result"]["task"]["status"]["state"], "TASK_STATE_COMPLETED",
        "{completed}"
    );

    entry.close();
    let after_close = versioned_rpc(
        &app,
        "Bearer good",
        Some("1.0"),
        "after-close",
        "SendMessage",
        versioned_send("test.echo", "after-close", false),
    )
    .await;
    let state = after_close["result"]["task"]["status"]["state"]
        .as_str()
        .or_else(|| after_close["error"]["message"].as_str());
    assert!(
        state != Some("TASK_STATE_COMPLETED"),
        "closed BoundEntry must stop new requests: {after_close}"
    );
}

#[test]
fn standalone_a2a_rejects_declared_retired_config_keys() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("apcore.yaml"), "pipeline: []\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_apcore-a2a"))
        .current_dir(project.path())
        .env_remove("APCORE_CONFIG_FILE")
        .env_remove("APCORE_JWT_SECRET")
        .env_remove("APCORE_A2A_ACL_FILE")
        .env_remove("APCORE_A2A_AUDIT_FILE")
        .args(["--extensions-dir", "./ext"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("CONFIG_INVALID") && stderr.contains("pipeline"),
        "{stderr}"
    );
}
