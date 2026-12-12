//! Conformance driver for `async_task_cancellation.json` (sync findings
//! A-D-003 / A-D-004).
//!
//! - A-D-003: submitting beyond `max_tasks` MUST raise the typed
//!   `TASK_LIMIT_EXCEEDED` error (catchable by code, not a bare error).
//! - A-D-004: cancelling a task while it is in retry backoff MUST stop further
//!   retry attempts and end in CANCELLED — expressed as a deterministic
//!   invariant on attempt count + final status, NOT a latency assertion.
//!
//! Both cases are driven by the fixture's per-case `action`.
#![allow(clippy::pedantic)] // fixture-driven test file: casts/layout follow the fixture schema

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::ExecutorSettings;
use apcore::module::Module;
use apcore::registry::registry::Registry;
use apcore::Executor;
use apcore_kit::runtime::async_task::{AsyncTaskManager, RetryConfig, TaskStatus};
use async_trait::async_trait;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Fixture loading
// ---------------------------------------------------------------------------

use crate::runtime_fixture_common::load_fixture;

fn fixture_case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases must be an array")
        .iter()
        .find(|c| c["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture missing test case {id}"))
}

// ---------------------------------------------------------------------------
// Test modules
// ---------------------------------------------------------------------------

/// A module that runs "forever" (until cancelled) so it occupies its slot,
/// letting a second submit hit the capacity limit.
struct LongRunningModule;

#[async_trait]
impl Module for LongRunningModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "long-running module that occupies a task slot"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        // Sleep long enough that the slot is still occupied when the second
        // submit is attempted.
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok(json!({"done": true}))
    }
}

/// Rejects each invocation before dispatch and counts admission attempts.
#[derive(Debug)]
struct RefusingExecutor {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl apcore_kit::runtime::TaskExecutor for RefusingExecutor {
    async fn call_async(
        &self,
        _: &str,
        _: Value,
        _: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let mut error = ModuleError::new(ErrorCode::GeneralInternalError, "admission refused");
        error
            .details
            .insert("execution_state".into(), json!("not_executed"));
        Err(error.with_retryable(true))
    }
}

// ---------------------------------------------------------------------------
// A-D-003: submit over capacity raises TASK_LIMIT_EXCEEDED
// ---------------------------------------------------------------------------

#[tokio::test]
async fn submit_over_capacity_raises_task_limit_exceeded() {
    let fixture = load_fixture("async_task_cancellation.json");
    let tc = fixture_case(&fixture, "submit_over_capacity_raises_task_limit_exceeded");

    let max_tasks = tc["max_tasks"].as_u64().expect("max_tasks") as usize;
    let max_concurrent = tc["max_concurrent"].as_u64().expect("max_concurrent") as usize;
    let submit_count = tc["submit_count"].as_u64().expect("submit_count");
    let expected_error = tc["expected_error"].as_str().expect("expected_error");
    assert_eq!(
        expected_error, "TASK_LIMIT_EXCEEDED",
        "fixture contract drift: expected_error must be TASK_LIMIT_EXCEEDED"
    );

    let registry = Arc::new(Registry::new());
    registry
        .register_module("test.long_running", Box::new(LongRunningModule))
        .unwrap();
    let executor = Arc::new(Executor::with_settings(
        registry,
        ExecutorSettings::default(),
    ));
    let mgr = AsyncTaskManager::new(executor, max_concurrent, max_tasks);

    // First submit occupies the single slot.
    let first = mgr.submit("test.long_running", json!({}), None).await;
    assert!(
        first.is_ok(),
        "first submit must succeed; got {:?}",
        first.err()
    );

    // Submit the remaining (second) task(s); the over-capacity submit MUST
    // raise the typed TASK_LIMIT_EXCEEDED error.
    let mut last_err: Option<ModuleError> = None;
    for _ in 1..submit_count {
        match mgr.submit("test.long_running", json!({}), None).await {
            Ok(_) => {
                panic!("submit beyond max_tasks={max_tasks} must be rejected, but it succeeded")
            }
            Err(e) => last_err = Some(e),
        }
    }

    let err = last_err.expect("over-capacity submit must produce an error");
    assert_eq!(
        err.code,
        ErrorCode::official("TASK_LIMIT_EXCEEDED"),
        "over-capacity submit must raise the typed TASK_LIMIT_EXCEEDED error, got {:?}",
        err.code
    );

    // Tidy up the long-running background task.
    mgr.shutdown().await.expect("store shutdown");
}

// ---------------------------------------------------------------------------
// A-D-004: cancel during backoff stops further retries
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancel_during_backoff_stops_further_retries() {
    let fixture = load_fixture("async_task_cancellation.json");
    let tc = fixture_case(&fixture, "cancel_during_backoff_stops_further_retries");

    let max_retries = tc["max_retries"].as_u64().expect("max_retries") as u32;
    let retry_delay_ms = tc["retry_delay_ms"].as_u64().expect("retry_delay_ms");
    let backoff_multiplier = tc["backoff_multiplier"]
        .as_f64()
        .expect("backoff_multiplier");
    let expected_final_status = tc["expected_final_status"]
        .as_str()
        .expect("expected_final_status");
    assert_eq!(
        expected_final_status, "cancelled",
        "fixture contract drift: expected_final_status must be cancelled"
    );

    let attempts = Arc::new(AtomicUsize::new(0));
    let executor = Arc::new(RefusingExecutor {
        attempts: Arc::clone(&attempts),
    });
    let mgr = AsyncTaskManager::new(executor, /*max_concurrent=*/ 4, /*max_tasks=*/ 4);

    // `RetryConfig` is `#[non_exhaustive]`; build from default and set fields.
    let mut retry = RetryConfig::default();
    retry.max_retries = max_retries;
    retry.retry_delay_ms = retry_delay_ms;
    retry.backoff_multiplier = backoff_multiplier;

    let task_id = mgr
        .submit_with_retry("test.always_fail", json!({}), None, Some(retry))
        .await
        .expect("submit_with_retry must succeed");

    // Wait for the FIRST failure: the module body has run exactly once and the
    // task is now sleeping in its (>= retry_delay_ms) backoff window. Poll the
    // attempt counter rather than asserting on timing.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if attempts.load(Ordering::SeqCst) >= 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "module never executed its first attempt"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Record the attempt count at the moment of cancel, then cancel while the
    // task is in backoff (retry_delay_ms is large enough to guarantee the
    // window is still open).
    let attempts_at_cancel = attempts.load(Ordering::SeqCst);
    let cancelled = mgr.cancel(&task_id).await.expect("store write");
    assert!(cancelled, "cancel() must report success for an active task");

    // Give the runtime ample time to honor the cancel and (in a buggy SDK)
    // run any further retry attempt. The deterministic invariant: no further
    // attempt may start after the cancel.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let attempts_after = attempts.load(Ordering::SeqCst);
    assert_eq!(
        attempts_after, attempts_at_cancel,
        "cancelling during backoff MUST stop further retry attempts: \
         attempts went from {attempts_at_cancel} to {attempts_after}"
    );

    let info = mgr
        .get_status(&task_id)
        .expect("store read")
        .expect("task status must be retrievable");
    assert_eq!(
        info.status,
        TaskStatus::Cancelled,
        "cancelled task must end in CANCELLED, got {:?}",
        info.status
    );
}
