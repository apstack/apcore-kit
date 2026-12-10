//! Conformance driver for `async_task_cancellation.json`.
//!
//! The fixture pins two deterministic invariants:
//!
//! - Submitting beyond the configured capacity MUST raise the typed
//!   `TASK_LIMIT_EXCEEDED` error, not a generic failure.
//! - Cancelling a task MUST stop further execution: the in-flight attempt does
//!   not run again and the task ends in `cancelled`.
//!
//! `apcore_kit::runtime::AsyncTaskManager` gates on `max_concurrent` rather than
//! a separate `max_tasks` ceiling, so the capacity case maps the fixture's
//! `max_concurrent`. The Kit manager currently has no retry/backoff policy
//! (unlike Core's), so the cancellation case is driven against an in-flight
//! attempt: the observable invariants — attempt count frozen after cancel and
//! final status `cancelled` — are the same ones the fixture states, applied to
//! the scheduling model the Kit runtime actually implements.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore_kit::runtime::{AsyncTaskManager, TaskExecutor, TaskStatus};

use crate::runtime_fixture_common::load_fixture;

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

/// Occupies its task slot for the duration of the test.
#[derive(Debug)]
struct LongRunningExecutor;

#[async_trait]
impl TaskExecutor for LongRunningExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok(json!({ "done": true }))
    }
}

// ---------------------------------------------------------------------------
// Capacity: a submit past the limit raises TASK_LIMIT_EXCEEDED
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_submit_over_capacity_raises_task_limit_exceeded() {
    let fixture = load_fixture("async_task_cancellation.json");
    let case = case(&fixture, "submit_over_capacity_raises_task_limit_exceeded");

    let max_concurrent = usize::try_from(case["max_concurrent"].as_u64().expect("max_concurrent"))
        .expect("max_concurrent fits in usize");
    let submit_count = case["submit_count"].as_u64().expect("submit_count");
    let expected_error = case["expected_error"].as_str().expect("expected_error");
    assert_eq!(expected_error, "TASK_LIMIT_EXCEEDED");

    let manager = AsyncTaskManager::new(Arc::new(LongRunningExecutor), max_concurrent);

    let first = manager
        .submit("test.long_running", json!({}), None)
        .expect("first submit occupies the slot");
    assert!(!first.is_empty());

    let mut last_error: Option<ModuleError> = None;
    for _ in 1..submit_count {
        match manager.submit("test.long_running", json!({}), None) {
            Ok(task_id) => panic!("submit beyond capacity must fail, got task {task_id}"),
            Err(error) => last_error = Some(error),
        }
    }

    let error = last_error.expect("an over-capacity submit must produce an error");
    assert_eq!(
        error.code,
        ErrorCode::TaskLimitExceeded,
        "over-capacity submit must raise the typed TASK_LIMIT_EXCEEDED error, got {:?}",
        error.code
    );
    let wire: Value = serde_json::to_value(error.code).expect("error code serializes");
    assert_eq!(wire, json!("TASK_LIMIT_EXCEEDED"));

    manager.shutdown().await.expect("shutdown");
}

// ---------------------------------------------------------------------------
// Cancellation: no further attempt after cancel; final status cancelled
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct CooperativeExecutor {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl TaskExecutor for CooperativeExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        // A cooperative module: it observes cancellation and stops. The
        // manager never re-invokes the body, so the attempt counter stays put.
        for _ in 0..400 {
            if ctx
                .cancel_token
                .as_ref()
                .is_some_and(apcore::cancel::CancelToken::is_cancelled)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "cancellation probe",
        ))
    }
}

#[tokio::test]
async fn case_cancel_during_backoff_stops_further_retries() {
    let fixture = load_fixture("async_task_cancellation.json");
    let case = case(&fixture, "cancel_during_backoff_stops_further_retries");

    let expected_final_status = case["expected_final_status"]
        .as_str()
        .expect("expected_final_status");
    assert_eq!(expected_final_status, "cancelled");
    assert_eq!(
        case["expected_no_attempt_after_cancel"].as_bool(),
        Some(true)
    );

    let attempts = Arc::new(AtomicUsize::new(0));
    let manager = AsyncTaskManager::new(
        Arc::new(CooperativeExecutor {
            attempts: Arc::clone(&attempts),
        }),
        4,
    );

    let task_id = manager
        .submit("test.always_fail", json!({}), None)
        .expect("submit");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while attempts.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "module never started its first attempt"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let attempts_at_cancel = attempts.load(Ordering::SeqCst);
    assert!(
        manager.cancel(&task_id),
        "cancel must report success for an active task"
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = manager.get_status(&task_id).expect("task present").status;
        if status == TaskStatus::Cancelled {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task never reached Cancelled; current status {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert_eq!(
        attempts.load(Ordering::SeqCst),
        attempts_at_cancel,
        "cancelling MUST stop further attempts"
    );
    assert_eq!(
        manager.get_status(&task_id).expect("task present").status,
        TaskStatus::Cancelled
    );
}
