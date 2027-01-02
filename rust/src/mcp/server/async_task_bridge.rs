//! AsyncTaskBridge — routes async-hinted modules through apcore's
//! [`AsyncTaskManager`] and exposes the `__apcore_task_*` meta-tools.
//!
//! See `docs/features/async-task-bridge.md` for the full feature spec.
//!
//! This bridge is a thin routing layer:
//! * Modules whose descriptor carries `metadata.async == true` OR
//!   `annotations.extra["mcp_async"] == "true"` are routed through
//!   [`AsyncTaskManager::submit`].
//! * Four reserved MCP tool names are registered:
//!   - `__apcore_task_submit`
//!   - `__apcore_task_status`
//!   - `__apcore_task_cancel`
//!   - `__apcore_task_list`
//! * Module ids starting with `__apcore_` are rejected by the bridge to
//!   keep the meta-tool namespace reserved.
//! * When the caller supplies `_meta.progressToken`, the progress token is
//!   recorded and (future) progress events are fanned out via
//!   `notifications/progress`.
//! * Completed results are redacted using the producing registration's
//!   output schema before the task manager persists them.

// apcore::ModuleError is a large enum; the bridge returns it through the
// normal apcore error mapper rather than boxing, matching the convention
// used elsewhere in this crate (see src/server/router.rs).
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub use crate::task_management::{
    AsyncTaskManager, InMemoryTaskStore, TaskExecutor, TaskInfo, TaskStatus, TaskStore,
};
use apcore::executor::Executor as ApcoreExecutor;
use apcore::registry::registry::Registry;
use apcore::registry::ModuleDescriptor;
use apcore::{Context, Identity};
use serde_json::{json, Value};

use crate::mcp::server::router::SendNotificationFn;
use crate::mcp::server::types::Tool;

/// Minimal submit result envelope returned by [`AsyncTaskBridge::submit`].
///
/// Matches the Python+TS protocol shape `{task_id, status: "pending"}`.
/// [D10-003]
#[derive(Debug, Clone)]
pub struct SubmitResult {
    /// The allocated task ID.
    pub task_id: String,
    /// Always `"pending"` at submit time.
    pub status: String,
}

/// Reserved prefix for MCP meta-tools.
pub const META_TOOL_PREFIX: &str = "__apcore_";

/// Meta-tool names.
pub const META_TOOL_SUBMIT: &str = "__apcore_task_submit";
pub const META_TOOL_STATUS: &str = "__apcore_task_status";
pub const META_TOOL_CANCEL: &str = "__apcore_task_cancel";
pub const META_TOOL_LIST: &str = "__apcore_task_list";
/// `__apcore_module_preview` — apcore PROTOCOL_SPEC §5.6 / §12.8.
/// Surfaces `Module.preview()` and the rest of the dry-run preflight
/// checks (input validation, ACL, approval requirement) to MCP clients
/// without side effects, so AI orchestrators can ask "what would change
/// in the world if I called this module?" before executing.
pub const META_TOOL_PREVIEW: &str = "__apcore_module_preview";

/// Default `AsyncTaskManager` configuration.
pub const DEFAULT_MAX_CONCURRENT: usize = 10;
pub const DEFAULT_MAX_TASKS: usize = 1000;

/// Bridge for routing async-hinted module calls through
/// [`AsyncTaskManager`] and exposing the `__apcore_task_*` meta-tools.
pub struct AsyncTaskBridge {
    /// Shared apcore async task manager.
    manager: Arc<AsyncTaskManager>,
    /// Reference to the executor, retained so that `handle_submit` can
    /// look up the module descriptor via `executor.registry()` to enforce
    /// the spec's `ASYNC_MODULE_NOT_ASYNC` rejection rule. [A-D-008]
    executor: Arc<ApcoreExecutor>,
    bound_entry: Option<Arc<apcore::entry::BoundEntry>>,
    task_executor: Arc<BridgeTaskExecutor>,
    /// Map of task_id → progressToken recorded at submit time for
    /// progress fan-out on terminal transitions.
    progress_tokens: Arc<Mutex<HashMap<String, Value>>>,
    /// Map of task_id → MCP notification sender, recorded at submit time
    /// when the caller supplied both a progress token and a notification
    /// channel. [`AsyncTaskBridge::emit_progress`] fans out
    /// `notifications/progress` messages to the recorded sender. [A-D-220]
    ///
    /// **Per-language idiom note.** Python and TypeScript install a
    /// `ProgressCallback` directly under `context.data[MCP_PROGRESS_KEY]`
    /// so module-side `report_progress(context)` looks the callback up.
    /// Rust's `report_progress(ctx, callback, ...)` takes the callback
    /// explicitly because `apcore::Context::data` holds JSON `Value`s
    /// (cannot store closures). The bridge therefore owns the sender map
    /// itself and exposes [`AsyncTaskBridge::emit_progress`] as the
    /// fan-out point — module-side ergonomics differ from Py/TS by design.
    progress_senders: Arc<Mutex<HashMap<String, SendNotificationFn>>>,
    /// Map of session/connection key → set of task ids launched from that
    /// session, so [`AsyncTaskBridge::cancel_session_tasks`] can cancel
    /// them cooperatively when the transport detects disconnect.
    session_tasks: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// Prevent readers from seeing a new task until its scoped owner is recorded.
    scoped_task_owners: tokio::sync::RwLock<HashMap<String, String>>,
    task_capacity: usize,
}

struct BridgeTaskExecutor {
    executor: Arc<ApcoreExecutor>,
    bound_entry: Option<Arc<apcore::entry::BoundEntry>>,
    output_schemas: std::sync::RwLock<HashMap<String, Value>>,
}

impl std::fmt::Debug for BridgeTaskExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeTaskExecutor")
            .field(
                "scope",
                &self.bound_entry.as_ref().map(|entry| entry.scope()),
            )
            .finish()
    }
}

#[async_trait::async_trait]
impl TaskExecutor for BridgeTaskExecutor {
    fn enable_nested_calls(self: Arc<Self>) {
        ApcoreExecutor::enable_nested_calls(&self.executor);
    }

    fn requires_audited_retry_state(&self) -> bool {
        true
    }

    fn projects_task_results(&self) -> bool {
        true
    }

    async fn call_async(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        crate::exact_probe::check_module(&self.executor, module_id, None)
            .map_err(apcore::ModuleError::invalid_input)?;
        let registry = self.executor.registry();
        let producing = registry.resolve_slot_snapshot(module_id, None);
        let output = if let Some(entry) = &self.bound_entry {
            entry.call(module_id, inputs, Some(ctx), None).await?
        } else {
            self.executor
                .call(module_id, inputs, Some(ctx), None)
                .await?
        };
        let Ok((module, descriptor, handle)) = producing else {
            return Ok(json!(apcore::REDACTED_VALUE));
        };
        if !registry.resolve_slot_snapshot(module_id, None).is_ok_and(
            |(current, _, current_handle)| {
                current_handle == handle && Arc::ptr_eq(&current, &module)
            },
        ) {
            // The dispatch may have run under another slot or generation.
            return Ok(json!(apcore::REDACTED_VALUE));
        }

        let configured = self
            .output_schemas
            .read()
            .unwrap_or_else(|p| p.into_inner());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let projected = apcore::redact_sensitive(&output, &descriptor.output_schema);
            let projected = apcore::redact_sensitive(&projected, &module.output_schema());
            match configured.get(module_id) {
                Some(schema) => apcore::redact_sensitive(&projected, schema),
                None => projected,
            }
        }));
        Ok(result.unwrap_or_else(|_| {
            tracing::debug!(module_id, "task-result projection failed");
            json!(apcore::REDACTED_VALUE)
        }))
    }
}

impl AsyncTaskBridge {
    /// Create a new bridge backed by the given apcore executor.
    pub fn new(executor: Arc<ApcoreExecutor>) -> Self {
        Self::with_limits(executor, DEFAULT_MAX_CONCURRENT, DEFAULT_MAX_TASKS)
    }

    pub(crate) fn for_bound_entry(entry: Arc<apcore::entry::BoundEntry>) -> Self {
        Self::with_backend(
            Arc::clone(entry.executor()),
            Some(entry),
            DEFAULT_MAX_CONCURRENT,
            DEFAULT_MAX_TASKS,
        )
    }

    /// Create a new bridge with explicit concurrency/task limits.
    pub fn with_limits(
        executor: Arc<ApcoreExecutor>,
        max_concurrent: usize,
        max_tasks: usize,
    ) -> Self {
        Self::with_backend(executor, None, max_concurrent, max_tasks)
    }

    fn with_backend(
        executor: Arc<ApcoreExecutor>,
        bound_entry: Option<Arc<apcore::entry::BoundEntry>>,
        max_concurrent: usize,
        max_tasks: usize,
    ) -> Self {
        let task_executor = Arc::new(BridgeTaskExecutor {
            executor: Arc::clone(&executor),
            bound_entry: bound_entry.clone(),
            output_schemas: std::sync::RwLock::default(),
        });
        Self {
            manager: Arc::new(AsyncTaskManager::new(
                Arc::clone(&task_executor) as Arc<dyn TaskExecutor>,
                if max_concurrent == 0 {
                    tokio::sync::Semaphore::MAX_PERMITS
                } else {
                    max_concurrent
                },
                max_tasks,
            )),
            executor,
            bound_entry,
            task_executor,
            progress_tokens: Arc::new(Mutex::new(HashMap::new())),
            progress_senders: Arc::new(Mutex::new(HashMap::new())),
            session_tasks: Arc::new(Mutex::new(HashMap::new())),
            scoped_task_owners: tokio::sync::RwLock::default(),
            task_capacity: max_tasks,
        }
    }

    /// Apply additional output schemas when redacting task results.
    pub fn with_output_schemas(self, schemas: HashMap<String, Value>) -> Self {
        *self
            .task_executor
            .output_schemas
            .write()
            .unwrap_or_else(|p| p.into_inner()) = schemas;
        self
    }

    /// Direct access to the underlying manager (used for shutdown).
    pub fn manager(&self) -> &Arc<AsyncTaskManager> {
        &self.manager
    }

    /// Check whether a module descriptor is async-hinted.
    ///
    /// Primary public API matching Python `is_async_module(descriptor)` and
    /// TS `isAsyncModule(descriptor)` — takes the full descriptor. [D10-005]
    pub fn is_async_module_descriptor(descriptor: &ModuleDescriptor) -> bool {
        let extra = descriptor.annotations.as_ref().map(|a| &a.extra);
        Self::is_async_module(&descriptor.metadata, extra)
    }

    /// Field-level async detection (internal). Prefer [`Self::is_async_module_descriptor`].
    ///
    /// Async modules are those with:
    /// - `metadata.async == true`, or
    /// - `annotations.extra["mcp_async"] == "true"` (string or bool).
    pub fn is_async_module(
        metadata: &HashMap<String, Value>,
        annotations_extra: Option<&HashMap<String, Value>>,
    ) -> bool {
        // Match Python's case-insensitive comparison so YAML-round-tripped
        // hint values ("True", "TRUE", "TrUe") dispatch identically across
        // SDKs. [A-003 cross-lang fix]
        let is_truthy_async_string = |v: &Value| {
            v.as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
        };
        if let Some(v) = metadata.get("async") {
            if v.as_bool() == Some(true) || is_truthy_async_string(v) {
                return true;
            }
        }
        if let Some(extra) = annotations_extra {
            if let Some(v) = extra.get("mcp_async") {
                if v.as_bool() == Some(true) || is_truthy_async_string(v) {
                    return true;
                }
            }
        }
        false
    }

    /// Look up `module_id` against this bridge's executor's registry and
    /// return whether the descriptor is async-hinted.
    ///
    /// Dynamic counterpart to the static `async_module_ids` set the
    /// router previously used: callers that mutate the registry at
    /// runtime (dynamic-tool-registration via `RegistryListener`) will
    /// have their newly-registered async modules routed through the
    /// bridge without the router needing a refresh. [A-D-031]
    pub fn is_async_module_registered_self(&self, module_id: &str) -> bool {
        Self::is_async_registered(self.executor.registry(), module_id)
    }

    /// Check whether an async hint applies to a module registered in the
    /// given apcore registry.
    pub fn is_async_registered(registry: &Registry, module_id: &str) -> bool {
        let Ok(Some(desc)) = registry.get_definition(module_id) else {
            return false;
        };
        let extra = desc.annotations.as_ref().map(|a| &a.extra);
        Self::is_async_module(&desc.metadata, extra)
    }

    /// Return `true` if a module id is reserved by the bridge.
    pub fn is_reserved_id(module_id: &str) -> bool {
        module_id.starts_with(META_TOOL_PREFIX)
    }

    /// Submit a module for asynchronous execution.
    ///
    /// Returns a `SubmitResult { task_id, status: "pending" }` envelope on
    /// success, matching Python+TS's `{task_id, status: "pending"}` shape.
    /// [D10-003]
    ///
    /// The `__apcore_*` reserved-id guard is NOT applied here; it belongs
    /// exclusively in the `__apcore_task_submit` meta-tool handler so that
    /// callers can call `submit()` directly without being blocked by the
    /// meta-tool namespace enforcement. [D10-004]
    ///
    /// When both `progress_token` AND `send_notification` are provided,
    /// the sender is stored on the bridge keyed by task_id so subsequent
    /// calls to [`AsyncTaskBridge::emit_progress`] fan out
    /// `notifications/progress` messages to the original MCP client.
    /// Closes cross-language progress-emission gap. [A-D-220]
    pub async fn submit(
        &self,
        module_id: &str,
        inputs: Value,
        identity: Option<Identity>,
        progress_token: Option<Value>,
        send_notification: Option<SendNotificationFn>,
        session_key: Option<&str>,
    ) -> Result<SubmitResult, apcore::errors::ModuleError> {
        let context: Context<Value> = identity.map_or_else(Context::anonymous, Context::new);
        self.submit_with_context(
            module_id,
            inputs,
            context,
            progress_token,
            send_notification,
            session_key,
        )
        .await
    }

    /// Submit a module using a context derived from the original MCP call.
    ///
    /// Preserves the caller's identity, trace information and idempotency key
    /// (and any other governance-relevant context attributes) while marking
    /// the execution as a background task.
    pub async fn submit_with_context(
        &self,
        module_id: &str,
        inputs: Value,
        context: Context<Value>,
        progress_token: Option<Value>,
        send_notification: Option<SendNotificationFn>,
        session_key: Option<&str>,
    ) -> Result<SubmitResult, apcore::errors::ModuleError> {
        crate::exact_probe::check_module(&self.executor, module_id, None)
            .map_err(apcore::ModuleError::invalid_input)?;
        if inputs.get("_approval_token").is_some() {
            return Err(apcore::errors::ModuleError::new(
                apcore::errors::ErrorCode::GeneralInvalidInput,
                "Background tasks do not support approval resumption",
            ));
        }
        let owner = context.identity.as_ref().and_then(Identity::owner_key);
        // `Context::clone()` shares the data map. Detach before marking the
        // background invocation so the caller's original context stays clean.
        let mut context = context;
        let detached_data = context.data.read().clone();
        context.data = Arc::new(parking_lot::RwLock::new(detached_data));
        context.data.write().insert(
            crate::mcp::adapters::approval::BACKGROUND_APPROVAL_CONTEXT_KEY.into(),
            Value::Bool(true),
        );
        let mut owners = self.scoped_task_owners.write().await;
        let task_id = self
            .manager
            .submit(module_id, inputs, Some(context))
            .await?;
        if let Some(owner) = owner {
            if owners.len() >= self.task_capacity.saturating_mul(2) {
                if let Ok(tasks) = self.manager.list_tasks(None) {
                    let live: HashSet<_> = tasks.into_iter().map(|task| task.task_id).collect();
                    owners.retain(|id, _| live.contains(id));
                }
            }
            owners.insert(task_id.clone(), owner);
        }
        drop(owners);

        // Store progress sink: token + sender pair, mirroring the Python
        // `_install_progress_sink` and TS inline-closure patterns. [A-D-220]
        // We require BOTH token and sender to install — a token without a
        // sender has nowhere to fan out to, and a sender without a token
        // has no way to identify the request to the MCP client.
        if let (Some(token), Some(sender)) = (progress_token, send_notification) {
            {
                let mut guard = self
                    .progress_tokens
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                guard.insert(task_id.clone(), token);
            }
            {
                let mut guard = self
                    .progress_senders
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                guard.insert(task_id.clone(), sender);
            }
        }

        if let Some(session) = session_key {
            let mut guard = self.session_tasks.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .entry(session.to_string())
                .or_default()
                .push(task_id.clone());
        }

        Ok(SubmitResult {
            task_id,
            status: "pending".to_string(),
        })
    }

    /// Emit a `notifications/progress` message for the given task.
    ///
    /// Looks up the task's stored progress token and notification sender
    /// (recorded by [`AsyncTaskBridge::submit`] when both were supplied)
    /// and fans out a notification to the MCP client. No-op if the task
    /// has no recorded sink. [A-D-220]
    ///
    /// The notification shape matches Python+TS:
    /// ```json
    /// {
    ///   "method": "notifications/progress",
    ///   "params": {
    ///     "progressToken": <token>,
    ///     "progress": <f64>,
    ///     "total": <f64 | null>,
    ///     "message": <string?>  // omitted when None
    ///   }
    /// }
    /// ```
    pub async fn emit_progress(
        &self,
        task_id: &str,
        progress: f64,
        total: Option<f64>,
        message: Option<&str>,
    ) {
        let (token, sender) = {
            let token_guard = self
                .progress_tokens
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let sender_guard = self
                .progress_senders
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let token = match token_guard.get(task_id) {
                Some(t) => t.clone(),
                None => return,
            };
            let sender = match sender_guard.get(task_id) {
                Some(s) => Arc::clone(s),
                None => return,
            };
            (token, sender)
        };

        let mut params = serde_json::Map::new();
        params.insert("progressToken".to_string(), token);
        params.insert("progress".to_string(), json!(progress));
        params.insert(
            "total".to_string(),
            total.map(|t| json!(t)).unwrap_or(Value::Null),
        );
        if let Some(msg) = message {
            params.insert("message".to_string(), Value::String(msg.to_string()));
        }
        let notification = json!({
            "method": "notifications/progress",
            "params": Value::Object(params),
        });
        if let Err(e) = sender(notification).await {
            tracing::debug!(task_id = %task_id, "failed to send progress notification: {e}");
        }
    }

    /// Retrieve a projected task record or `None` when the task is unknown.
    ///
    /// Store errors propagate to the caller.
    pub fn get_status(
        &self,
        task_id: &str,
    ) -> Result<Option<TaskInfo>, apcore::errors::ModuleError> {
        self.manager.get_status(task_id)
    }

    /// Project a task as a summary for list responses.
    ///
    /// Mirrors the Python and TypeScript list projections: task metadata only,
    /// never the execution result payload. Sensitive output is exposed solely
    /// through `__apcore_task_status`, where it is redacted per module schema.
    fn task_summary_json(task: &TaskInfo) -> Value {
        json!({
            "task_id": task.task_id,
            "module_id": task.module_id,
            "status": task.status,
            "submitted_at": task.submitted_at,
            "started_at": task.started_at,
            "completed_at": task.completed_at,
        })
    }

    /// Cancel a running or pending task.
    ///
    /// [D11-103] Order matters here: `manager.cancel` is awaited FIRST so
    /// any progress notification emitted during the cancellation handshake
    /// can still observe the sender/token in our maps. Only after the
    /// manager has finalised the task do we drop the progress bindings —
    /// unconditionally, whether `manager.cancel` succeeded or returned a
    /// store error, so a failed cancellation never leaks the progress
    /// sink. Matches Python (async_task_bridge.py:458-460) and TypeScript
    /// (async_task_bridge.ts:590-596).
    ///
    /// # Errors
    ///
    /// Propagates the underlying `AsyncTaskManager`'s store error (apcore
    /// 0.31.0, D-81) — the cancellation OUTCOME is still the boolean;
    /// `Ok(false)` means an unknown or already-terminal task.
    pub async fn cancel(&self, task_id: &str) -> Result<bool, apcore::errors::ModuleError> {
        let result = self.manager.cancel(task_id).await;
        {
            let mut guard = self
                .progress_tokens
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard.remove(task_id);
        }
        {
            let mut guard = self
                .progress_senders
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard.remove(task_id);
        }
        result
    }

    /// Cancel every task recorded under the given session key. Used by the
    /// transport layer when a client disconnects or cancels a request.
    ///
    /// Best-effort cleanup: a per-task store error is logged at debug level
    /// and does not abort the remaining cancellations (apcore 0.31.0, D-81,
    /// surfaced [`Self::cancel`]'s error; a disconnect-triggered cleanup
    /// has no caller left to report it to).
    ///
    /// Returns the number of tasks successfully cancelled.
    pub async fn cancel_session_tasks(&self, session_key: &str) -> usize {
        let ids: Vec<String> = {
            let mut map = self.session_tasks.lock().unwrap_or_else(|p| p.into_inner());
            map.remove(session_key).unwrap_or_default()
        };
        let mut n = 0;
        for id in &ids {
            match self.cancel(id).await {
                Ok(true) => n += 1,
                Ok(false) => {}
                Err(e) => {
                    tracing::debug!(
                        task_id = %id,
                        "cancel during session cleanup failed: {e}"
                    );
                }
            }
        }
        n
    }

    /// Handle a cancellation notification from a client, applying current authority.
    pub(crate) async fn cancel_for_request(&self, key: &str, identity: Option<&Identity>) {
        let session_tasks = self
            .session_tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .cloned()
            .unwrap_or_default();
        let mut cancelled = false;
        for id in session_tasks {
            if self
                .task_for_request(&id, identity)
                .await
                .is_ok_and(|task| task.is_some())
            {
                cancelled |= self.cancel(&id).await.unwrap_or(false);
            }
        }
        if !cancelled
            && self
                .task_for_request(key, identity)
                .await
                .is_ok_and(|task| task.is_some())
        {
            let _ = self.cancel(key).await;
        }
    }

    fn may_access_task(
        &self,
        task: &TaskInfo,
        context: &Context<Value>,
        current_owner: Option<&str>,
        stored_owner: Option<&str>,
    ) -> bool {
        stored_owner == current_owner
            && (stored_owner.is_none()
                || self
                    .executor
                    .get_callable_descriptor(&task.module_id, None, Some(context))
                    .is_some())
    }

    async fn task_for_request(
        &self,
        task_id: &str,
        identity: Option<&Identity>,
    ) -> Result<Option<TaskInfo>, apcore::errors::ModuleError> {
        let owners = self.scoped_task_owners.read().await;
        let current_owner = identity.and_then(Identity::owner_key);
        let context = identity
            .cloned()
            .map_or_else(Context::anonymous, Context::new);
        Ok(self
            .manager
            .get_status_async(task_id)
            .await?
            .filter(|task| {
                self.may_access_task(
                    task,
                    &context,
                    current_owner.as_deref(),
                    owners.get(task_id).map(String::as_str),
                )
            }))
    }

    /// List all tracked tasks, optionally filtered by status.
    ///
    /// # Errors
    ///
    /// Propagates the underlying `AsyncTaskManager`'s store error (apcore
    /// 0.31.0, D-81).
    pub fn list_tasks(
        &self,
        status: Option<TaskStatus>,
    ) -> Result<Vec<TaskInfo>, apcore::errors::ModuleError> {
        self.manager.list_tasks(status)
    }

    /// Cancel all pending/running tasks at server shutdown.
    ///
    /// # Errors
    ///
    /// Propagates the underlying `AsyncTaskManager`'s store error (apcore
    /// 0.31.0, D-81).
    pub async fn shutdown(&self) -> Result<(), apcore::errors::ModuleError> {
        self.manager.shutdown().await
    }

    /// Build the four reserved meta-tool definitions.
    pub fn build_meta_tools() -> Vec<Tool> {
        vec![
            Tool {
            output_schema: None,
                name: META_TOOL_SUBMIT.to_string(),
                description:
                    "Submit a module for asynchronous execution via apcore's AsyncTaskManager."
                        .to_string(),
                // Schema parity with Python+TS: additionalProperties:false
                // closes the meta-tool input shape against unknown keys.
                // [A-D-023]
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "module_id": { "type": "string" },
                        "arguments": { "type": "object" },
                        "version_hint": { "type": "string" }
                    },
                    "required": ["module_id"],
                    "additionalProperties": false
                }),
                annotations: None,
                meta: Some(json!({ "reserved": true })),
            },
            Tool {
            output_schema: None,
                name: META_TOOL_STATUS.to_string(),
                description:
                    "Query the TaskInfo projection for a previously submitted task."
                        .to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string" }
                    },
                    "required": ["task_id"],
                    "additionalProperties": false
                }),
                annotations: None,
                meta: Some(json!({ "reserved": true })),
            },
            Tool {
            output_schema: None,
                name: META_TOOL_CANCEL.to_string(),
                description: "Cancel a pending or running async task.".to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string" }
                    },
                    "required": ["task_id"],
                    "additionalProperties": false
                }),
                annotations: None,
                meta: Some(json!({ "reserved": true })),
            },
            Tool {
            output_schema: None,
                name: META_TOOL_LIST.to_string(),
                description:
                    "List all tracked tasks, optionally filtered by status (pending/running/completed/failed/cancelled)."
                        .to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "status": {
                            "type": "string",
                            "enum": ["pending", "running", "completed", "failed", "cancelled"]
                        }
                    },
                    "additionalProperties": false
                }),
                annotations: None,
                meta: Some(json!({ "reserved": true })),
            },
            Tool {
            output_schema: None,
                name: META_TOOL_PREVIEW.to_string(),
                description:
                    "Preview a module call: predict state changes, validate inputs, and \
                     check approval requirements WITHOUT executing the module. Returns \
                     {valid, requires_approval, predicted_changes, checks}. Use this \
                     before invoking destructive or stateful modules to let the AI \
                     orchestrator answer 'what would change in the world if I called \
                     this?' (apcore PROTOCOL_SPEC §5.6)."
                        .to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "module_id": { "type": "string" },
                        "arguments": { "type": "object" }
                    },
                    "required": ["module_id"],
                    "additionalProperties": false
                }),
                annotations: None,
                meta: Some(json!({ "reserved": true })),
            },
        ]
    }

    /// Handle a meta-tool invocation.
    ///
    /// Returns `Some(result_json)` when the call matched a meta-tool name,
    /// or `None` when the caller should fall through to the normal
    /// execution path.
    pub async fn handle_meta_tool(
        &self,
        tool_name: &str,
        arguments: &Value,
        identity: Option<Identity>,
        progress_token: Option<Value>,
        send_notification: Option<SendNotificationFn>,
        session_key: Option<&str>,
    ) -> Option<Result<Value, apcore::errors::ModuleError>> {
        self.handle_meta_tool_with_context(
            tool_name,
            arguments,
            identity.map_or_else(Context::anonymous, Context::new),
            progress_token,
            send_notification,
            session_key,
        )
        .await
    }

    pub(crate) async fn handle_meta_tool_with_context(
        &self,
        tool_name: &str,
        arguments: &Value,
        context: Context<Value>,
        progress_token: Option<Value>,
        send_notification: Option<SendNotificationFn>,
        session_key: Option<&str>,
    ) -> Option<Result<Value, apcore::errors::ModuleError>> {
        match tool_name {
            META_TOOL_SUBMIT => Some(
                self.handle_submit(
                    arguments,
                    context,
                    progress_token,
                    send_notification,
                    session_key,
                )
                .await,
            ),
            META_TOOL_STATUS => Some(
                self.handle_status(arguments, context.identity.as_ref())
                    .await,
            ),
            META_TOOL_CANCEL => Some(
                self.handle_cancel(arguments, context.identity.as_ref())
                    .await,
            ),
            META_TOOL_LIST => Some(self.handle_list(arguments, context.identity.as_ref()).await),
            META_TOOL_PREVIEW => Some(self.handle_preview(arguments, context.identity).await),
            _ => None,
        }
    }

    async fn handle_submit(
        &self,
        arguments: &Value,
        context: Context<Value>,
        progress_token: Option<Value>,
        send_notification: Option<SendNotificationFn>,
        session_key: Option<&str>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        // [A-D-AT-3] `as_str()` yields Some("") for an empty string, so the
        // emptiness check has to be explicit. Python
        // (`not isinstance(x, str) or not x`) and TypeScript
        // (`typeof x !== "string" || x.length === 0`) both reject, and the
        // spec Contracts pin `validates[non-empty string]`.
        let module_id = arguments
            .get("module_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_task_submit requires a non-empty 'module_id'",
                )
            })?;

        // [D10-004] Reserved-id guard belongs here in the meta-tool handler,
        // not in submit(). Python+TS only enforce this in the meta-tool handler
        // so that submit() can be called directly without restriction.
        if Self::is_reserved_id(module_id) {
            return Err(apcore::errors::ModuleError::new(
                apcore::errors::ErrorCode::GeneralInvalidInput,
                format!(
                    "module id '{module_id}' is reserved by the async task bridge (__apcore_ prefix)"
                ),
            ));
        }

        // Spec rule: __apcore_task_submit against a non-async module returns
        // ASYNC_MODULE_NOT_ASYNC. Python enforces this; TS+Rust were
        // previously skipping the check and silently wrapping sync-only
        // modules as async tasks. [A-D-008]
        let registry = self.executor.registry();
        if !Self::is_async_registered(registry, module_id) {
            return Err(apcore::errors::ModuleError::new(
                apcore::errors::ErrorCode::GeneralInvalidInput,
                format!(
                    "ASYNC_MODULE_NOT_ASYNC: module '{module_id}' is not async-hinted; \
                     use regular tools/call instead of __apcore_task_submit"
                ),
            ));
        }
        // [D11-101] Validate that `arguments`, when present and non-null,
        // is a JSON object. Mirrors the shape-check pattern already used in
        // `handle_preview` (above) so a stray array/scalar never silently
        // submits with empty inputs.
        let inputs = match arguments.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(Value::Object(_)) => arguments.get("arguments").cloned().unwrap_or(json!({})),
            Some(_) => {
                return Err(apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_task_submit requires `arguments` to be a JSON object",
                ));
            }
        };
        let result = self
            .submit_with_context(
                module_id,
                inputs,
                context,
                progress_token,
                send_notification,
                session_key,
            )
            .await?;
        Ok(json!({
            "task_id": result.task_id,
            "status": result.status,
        }))
    }

    async fn handle_status(
        &self,
        arguments: &Value,
        identity: Option<&Identity>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        // [A-D-AT-3] Reject an empty task_id up front; without this it
        // reached the registry and came back as ASYNC_TASK_NOT_FOUND instead of
        // an invalid-argument error, unlike Python and TypeScript.
        let task_id = arguments
            .get("task_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_task_status requires a non-empty 'task_id'",
                )
            })?;
        match self.task_for_request(task_id, identity).await? {
            Some(info) => {
                let mut value = serde_json::to_value(&info).unwrap_or(Value::Null);
                if let Some(object) = value.as_object_mut() {
                    object.remove("result_projected");
                    if info.status == TaskStatus::Completed && !info.result_projected {
                        // Externally stored records have no verified producing
                        // registration; never surface their raw result.
                        object.insert("result".to_owned(), json!(apcore::REDACTED_VALUE));
                    }
                }
                Ok(value)
            }
            // [D11-014] Align with Python's `_text_response({"error":
            // "ASYNC_TASK_NOT_FOUND", "task_id": ...}, is_error=True)` — return
            // Ok(json_envelope) with an error payload rather than Err(...).
            // This keeps the MCP response layer consistent: the router receives
            // Ok and can set `is_error: true` on the content item.
            None => Ok(json!({
                "error": "ASYNC_TASK_NOT_FOUND",
                "task_id": task_id,
                "is_error": true,
            })),
        }
    }

    async fn handle_cancel(
        &self,
        arguments: &Value,
        identity: Option<&Identity>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        // [A-D-AT-3] Same non-empty requirement as handle_status.
        let task_id = arguments
            .get("task_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_task_cancel requires a non-empty 'task_id'",
                )
            })?;
        // [D10-004] Pre-check task existence (matching Python `_handle_cancel_tool`).
        // Without this, unknown task_ids silently return `{cancelled: false}` —
        // callers can't distinguish "task existed and is uncancellable" from
        // "task never existed". Mirrors handle_status's existence-check path.
        if self.task_for_request(task_id, identity).await?.is_none() {
            return Ok(json!({
                "error": "ASYNC_TASK_NOT_FOUND",
                "task_id": task_id,
                "is_error": true,
            }));
        }
        let cancelled = self.cancel(task_id).await?;
        Ok(json!({ "task_id": task_id, "cancelled": cancelled }))
    }

    async fn handle_list(
        &self,
        arguments: &Value,
        identity: Option<&Identity>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        // [D11-102] Inspect the raw `status` value so non-string variants
        // (numbers, bools, arrays, objects) are rejected instead of silently
        // ignored by `as_str() → None`.
        let status_filter = match arguments.get("status") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(match s.as_str() {
                "pending" => TaskStatus::Pending,
                "running" => TaskStatus::Running,
                "completed" => TaskStatus::Completed,
                "failed" => TaskStatus::Failed,
                "cancelled" => TaskStatus::Cancelled,
                other => {
                    return Err(apcore::errors::ModuleError::new(
                        apcore::errors::ErrorCode::GeneralInvalidInput,
                        format!("unknown task status filter: {other}"),
                    ));
                }
            }),
            Some(_) => {
                return Err(apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_task_list `status` filter must be a string",
                ));
            }
        };
        let owners = self.scoped_task_owners.read().await;
        let current_owner = identity.and_then(Identity::owner_key);
        let context = identity
            .cloned()
            .map_or_else(Context::anonymous, Context::new);
        let tasks = self.list_tasks(status_filter)?;
        let tasks_json: Vec<Value> = tasks
            .into_iter()
            .filter(|task| {
                self.may_access_task(
                    task,
                    &context,
                    current_owner.as_deref(),
                    owners.get(&task.task_id).map(String::as_str),
                )
            })
            .map(|task| Self::task_summary_json(&task))
            .collect();
        Ok(json!({ "tasks": tasks_json }))
    }

    /// Run `executor.validate(module_id, inputs, context)` and return a
    /// JSON envelope with `valid`, `requires_approval`, `predicted_changes`,
    /// and `checks`. apcore PROTOCOL_SPEC §5.6 / §12.8.
    async fn handle_preview(
        &self,
        arguments: &Value,
        identity: Option<Identity>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        // [A-D-AT-3] An empty module_id used to reach
        // `executor.validate("", ..)` — an actual executor call the peers never
        // make.
        let module_id = arguments
            .get("module_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_module_preview requires a non-empty 'module_id'",
                )
            })?;
        // Reject reserved-prefix module ids the same way the submit branch
        // does — the preview meta-tool must not introspect the bridge's own
        // meta-tools (apcore PROTOCOL_SPEC §5.6 contract). Cross-SDK parity:
        // Python and TypeScript apply the same guard. [A-D-001]
        if Self::is_reserved_id(module_id) {
            return Err(apcore::errors::ModuleError::new(
                apcore::errors::ErrorCode::GeneralInvalidInput,
                format!(
                    "Reserved module id: '{}'. Names starting with '{}' \
                     are reserved for apcore-mcp meta-tools and cannot be \
                     previewed via this handler.",
                    module_id, META_TOOL_PREFIX,
                ),
            ));
        }
        // Preserve `arguments: null` verbatim — let the calling
        // business decide whether null is a valid input. Missing
        // ``arguments`` collapses to JSON null too (no caller intent
        // to pass inputs); structurally-wrong shapes (arrays, scalars)
        // are rejected because they can never represent a JSON object.
        let inputs = match arguments.get("arguments") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Object(_)) => arguments.get("arguments").cloned().unwrap_or(Value::Null),
            Some(_) => {
                return Err(apcore::errors::ModuleError::new(
                    apcore::errors::ErrorCode::GeneralInvalidInput,
                    "__apcore_module_preview requires 'arguments' to be a JSON object or null",
                ))
            }
        };
        let ctx_owned: Option<Context<Value>> = identity.map(Context::new);
        let ctx_ref = ctx_owned.as_ref();
        crate::exact_probe::check_module(&self.executor, module_id, None)
            .map_err(apcore::ModuleError::invalid_input)?;
        // executor.validate is non-throwing on input-shape errors; it
        // returns a structured PreflightResult with valid=false instead.
        let preflight = match &self.bound_entry {
            Some(entry) => {
                entry
                    .preflight(module_id, Some(&inputs), ctx_ref, None)
                    .await
            }
            None => self.executor.validate(module_id, &inputs, ctx_ref).await?,
        };

        // PROTOCOL_SPEC §12.8.5.1, implemented upstream in apcore 0.27:
        // `Executor::validate` MUST NOT invoke the module preflight/preview
        // hooks when the `acl` check failed, MUST NOT emit their checks, and
        // MUST leave `predicted_changes` empty. Before 0.27 it ran both hooks
        // on the strength of module lookup alone, so this bridge filtered the
        // two introspection checks out of the envelope by string to keep a
        // denied caller from reading the resolved binary and argv back out of
        // a preview.
        //
        // That filter is deleted rather than kept as a second line of defence.
        // With the gate upstream it can never be observed to act: no mutation
        // of it fails a test, which by this branch's own standard makes it
        // indistinguishable from dead code, and two guards where nobody can
        // tell which is load-bearing is worse than one that is pinned. What it
        // protected is asserted directly instead —
        // `upstream_withholds_module_introspection_from_a_denied_caller` pins
        // §12.8.5.1 against a real `Executor` (with
        // `upstream_still_introspects_for_an_allowed_caller` as its control, so
        // an apcore that stopped introspecting entirely cannot satisfy it for
        // the wrong reason), and
        // `preview_meta_tool_withholds_predicted_changes_when_acl_denies` pins
        // the same property end to end on this envelope.
        if preflight
            .checks
            .iter()
            .any(|c| c.check == apcore::module::ACL_CHECK_NAME && !c.passed)
        {
            // Operator signal, not a guard: apcore has already emptied the
            // envelope by this point. Bound to apcore's own constant so a
            // rename upstream is a compile error rather than a log line that
            // quietly stops firing.
            tracing::warn!(
                module_id = %module_id,
                "module preview denied by ACL; apcore withheld module introspection"
            );
        }

        let checks: Vec<Value> = preflight
            .checks
            .iter()
            .map(preflight_check_to_json)
            .collect();
        let predicted: Vec<Value> = preflight
            .predicted_changes
            .iter()
            .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
            .collect();
        Ok(json!({
            "valid": preflight.valid,
            // Reported verbatim, as apcore-python's and apcore-typescript's
            // bridges both do.
            //
            // Since apcore 0.28.0 (spec §6.9 row 3) this bit is no longer a
            // property of the module's annotations alone: it is the *union* of
            // the annotation, any `ExecutionPolicy` override, and the ACL's
            // verdict for this caller with these arguments (§6.1.6). What makes
            // returning it verbatim safe on a denial is narrower than the
            // earlier "it is unrelated to authorization" reasoning, which no
            // longer holds: the ACL component is constant `false` on the deny
            // path. `deny` + `approval: required` is rejected at load
            // (§6.1.6 rule 2) and a denial clears any pending requirement
            // (§6.1.4 rule 5), so `AccessDecision::approval_required` is always
            // `false` when `access == "deny"`. A denied caller therefore reads
            // only the policy/annotation half and learns nothing about the ACL
            // policy. Masking it anyway would make this the one SDK of three
            // answering `false` where the others answer `true`.
            "requires_approval": preflight.requires_approval,
            "predicted_changes": predicted,
            "checks": checks,
        }))
    }
}

/// Render a single [`apcore::module::PreflightCheckResult`] as the wire
/// object shared by the Python and TypeScript bridges.
fn preflight_check_to_json(check: &apcore::module::PreflightCheckResult) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("check".to_string(), Value::String(check.check.clone()));
    obj.insert("passed".to_string(), Value::Bool(check.passed));
    if let Some(err) = &check.error {
        obj.insert(
            "error".to_string(),
            serde_json::to_value(err).unwrap_or(Value::Null),
        );
    }
    if !check.warnings.is_empty() {
        obj.insert(
            "warnings".to_string(),
            Value::Array(check.warnings.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(obj)
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests;
