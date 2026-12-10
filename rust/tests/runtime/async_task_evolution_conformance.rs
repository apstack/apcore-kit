//! Conformance driver for `async_task_evolution.json`.
//!
//! The fixture covers the pluggable `TaskStore`, retry-with-backoff, and the
//! TTL reaper. `apcore_kit::runtime::AsyncTaskManager` in Rust ships the
//! in-memory store and task lifecycle, but not the retry policy, a
//! construction-time store injection hook, or the reaper. Cases that depend on
//! those APIs are marked `#[ignore]` with the missing surface named; the store
//! primitives and the lifecycle invariants the Kit manager does own are driven
//! for real.
//!
//! `every_fixture_case_is_accounted_for` fails if the fixture grows a case the
//! driver neither drives nor records, so an upstream addition cannot become a
//! silent gap.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore_kit::runtime::{
    AsyncTaskManager, InMemoryTaskStore, TaskExecutor, TaskInfo, TaskStatus, TaskStore,
};

use crate::runtime_fixture_common::load_fixture;

fn case<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture["test_cases"]
        .as_array()
        .expect("test_cases array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("fixture is missing case {id}"))
}

fn status(raw: &Value) -> TaskStatus {
    serde_json::from_value(raw.clone()).expect("fixture status is a known TaskStatus")
}

/// Map a fixture `task_info` / `stored_tasks` entry onto the Kit `TaskInfo`
/// shape. The fixture carries `submitted_at` / `retry_count` / `max_retries`,
/// which the Kit record does not model; those fields are not asserted here.
fn task_info(raw: &Value) -> TaskInfo {
    TaskInfo {
        task_id: raw["task_id"].as_str().expect("task_id").to_string(),
        module_id: raw["module_id"].as_str().expect("module_id").to_string(),
        owner_caller_id: None,
        status: status(&raw["status"]),
        created_at: raw["submitted_at"]
            .as_f64()
            .map_or_else(String::new, |value| value.to_string()),
        started_at: raw["started_at"].as_f64().map(|value| value.to_string()),
        completed_at: raw["completed_at"].as_f64().map(|value| value.to_string()),
        result: raw.get("result").filter(|value| !value.is_null()).cloned(),
        error: raw["error"].as_str().map(str::to_string),
    }
}

#[derive(Debug)]
struct EchoExecutor;

#[async_trait]
impl TaskExecutor for EchoExecutor {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        Ok(json!({ "module_id": module_id, "echo": inputs }))
    }
}

// ---------------------------------------------------------------------------
// Store selection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_in_memory_store_default() {
    let fixture = load_fixture("async_task_evolution.json");
    let case = case(&fixture, "in_memory_store_default");
    let expected = case["expected"]["store_type"].as_str().expect("store_type");
    assert_eq!(expected, "InMemoryTaskStore");

    // The manager has no `store_type_name()` accessor today; the observable
    // default-store contract is that a submitted task is retained and can be
    // read back without any store being supplied.
    let manager = AsyncTaskManager::new(Arc::new(EchoExecutor), 4);
    let task_id = manager
        .submit("worker.echo", json!({"value": 1}), None)
        .expect("submit");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let info = manager.get_status(&task_id).expect("task retained");
        if info.status == TaskStatus::Completed {
            assert_eq!(
                info.result.as_ref(),
                Some(&json!({"module_id": "worker.echo", "echo": {"value": 1}}))
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "default store never exposed a completed task; status {:?}",
            info.status
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let type_name = std::any::type_name::<InMemoryTaskStore>();
    assert!(type_name.contains("InMemoryTaskStore"), "{type_name}");
}

#[ignore = "apcore_kit::runtime::AsyncTaskManager has no with_store() construction hook"]
#[tokio::test]
async fn case_custom_store_injected() {
    let fixture = load_fixture("async_task_evolution.json");
    let case = case(&fixture, "custom_store_injected");
    assert_eq!(
        case["expected"]["store_type"].as_str(),
        Some("RedisTaskStore")
    );
    panic!("AsyncTaskManager::with_store() is not implemented in the Kit Rust runtime");
}

// ---------------------------------------------------------------------------
// TaskStore primitives
// ---------------------------------------------------------------------------

#[tokio::test]
async fn case_task_store_save_and_get() {
    let fixture = load_fixture("async_task_evolution.json");
    let case = case(&fixture, "task_store_save_and_get");

    let info = task_info(&case["task_info"]);
    let lookup_id = case["lookup_id"].as_str().expect("lookup_id");
    let store = InMemoryTaskStore::new();
    store.set(info);

    let found = store.get(lookup_id).expect("task must be found");
    let expected = &case["expected"];
    assert_eq!(expected["found"].as_bool(), Some(true));
    assert_eq!(found.task_id, expected["task_id"].as_str().unwrap());
    assert_eq!(
        serde_json::to_value(found.status).unwrap(),
        json!(expected["status"].as_str().unwrap())
    );
    assert_eq!(found.result.as_ref(), Some(&expected["result"]));
}

#[tokio::test]
async fn case_task_store_list_by_status() {
    let fixture = load_fixture("async_task_evolution.json");
    let case = case(&fixture, "task_store_list_by_status");

    let store = InMemoryTaskStore::new();
    for raw in case["stored_tasks"].as_array().expect("stored_tasks") {
        store.set(task_info(raw));
    }

    let wanted = status(&case["status_filter"].clone());
    let mut actual: Vec<String> = store
        .values()
        .into_iter()
        .filter(|task| task.status == wanted)
        .map(|task| task.task_id)
        .collect();
    actual.sort();

    let mut expected: Vec<String> = case["expected"]["task_ids"]
        .as_array()
        .expect("task_ids")
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    expected.sort();

    assert_eq!(actual, expected);
    assert_eq!(
        usize::try_from(case["expected"]["count"].as_u64().unwrap()).unwrap(),
        expected.len()
    );
}

/// D-82 makes insertion order normative. `InMemoryTaskStore` is backed by a
/// `HashMap`, so `values()` has no order contract; this case cannot pass until
/// the store preserves insertion order.
#[ignore = "InMemoryTaskStore is HashMap-backed and does not preserve D-82 insertion order"]
#[tokio::test]
async fn case_task_store_list_by_status_preserves_insertion_order() {
    let fixture = load_fixture("async_task_evolution.json");
    let case = case(&fixture, "task_store_list_by_status");

    let store = InMemoryTaskStore::new();
    for raw in case["stored_tasks"].as_array().expect("stored_tasks") {
        store.set(task_info(raw));
    }
    let wanted = status(&case["status_filter"].clone());
    let actual: Vec<String> = store
        .values()
        .into_iter()
        .filter(|task| task.status == wanted)
        .map(|task| task.task_id)
        .collect();
    let expected: Vec<String> = case["expected"]["task_ids"]
        .as_array()
        .expect("task_ids")
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    assert_eq!(actual, expected);
}

// ---------------------------------------------------------------------------
// Retry policy (not implemented by the Kit Rust AsyncTaskManager)
// ---------------------------------------------------------------------------

#[ignore = "AsyncTaskManager has no retry policy; RetryConfig lives only on the middleware layer"]
#[tokio::test]
async fn case_retry_scheduled_on_failure() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "retry_scheduled_on_failure");
    panic!("AsyncTaskManager::submit_with_retry() is not implemented in the Kit Rust runtime");
}

#[ignore = "AsyncTaskManager has no retry delay computation; RetryConfig::compute_delay_ms() does not exist"]
#[tokio::test]
async fn case_backoff_multiplier_applied() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "backoff_multiplier_applied");
    panic!("runtime::RetryConfig has no compute_delay_ms()");
}

#[ignore = "AsyncTaskManager has no retry policy"]
#[tokio::test]
async fn case_max_retries_exhausted_becomes_failed() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "max_retries_exhausted_becomes_failed");
    panic!("AsyncTaskManager does not retry");
}

// ---------------------------------------------------------------------------
// Reaper (not implemented by the Kit Rust AsyncTaskManager)
// ---------------------------------------------------------------------------

#[ignore = "AsyncTaskManager has no reaper"]
#[tokio::test]
async fn case_reaper_disabled_by_default() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "reaper_disabled_by_default");
    panic!("AsyncTaskManager has no start_reaper()");
}

#[ignore = "AsyncTaskManager has no reaper"]
#[tokio::test]
async fn case_reaper_deletes_expired_tasks() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "reaper_deletes_expired_tasks");
    panic!("AsyncTaskManager has no start_reaper()");
}

#[ignore = "AsyncTaskManager has no reaper"]
#[tokio::test]
async fn case_reaper_skips_running_tasks() {
    let fixture = load_fixture("async_task_evolution.json");
    let _ = case(&fixture, "reaper_skips_running_tasks");
    panic!("AsyncTaskManager has no start_reaper()");
}

// ---------------------------------------------------------------------------
// Accounting
// ---------------------------------------------------------------------------

#[test]
fn every_fixture_case_is_accounted_for() {
    let fixture = load_fixture("async_task_evolution.json");
    let declared: BTreeSet<String> = fixture["test_cases"]
        .as_array()
        .expect("test_cases")
        .iter()
        .map(|case| case["id"].as_str().unwrap().to_string())
        .collect();

    let accounted: BTreeSet<String> = [
        "in_memory_store_default",
        "custom_store_injected",
        "task_store_save_and_get",
        "task_store_list_by_status",
        "retry_scheduled_on_failure",
        "backoff_multiplier_applied",
        "max_retries_exhausted_becomes_failed",
        "reaper_disabled_by_default",
        "reaper_deletes_expired_tasks",
        "reaper_skips_running_tasks",
    ]
    .iter()
    .map(|id| (*id).to_string())
    .collect();

    assert_eq!(declared, accounted);
}
