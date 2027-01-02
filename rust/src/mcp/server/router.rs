//! ExecutionRouter — routes MCP tool calls to the apcore executor.
//!
//! Handles argument validation, execution dispatch, and output formatting.

// TODO(D11-110): Audit all fallible call sites (?, unwrap, expect, .await?) to ensure every
// error path funnels through ErrorMapper before propagation. See audit-report D11-110.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_stream::Stream;

use apcore::trace_context::{TraceContext, TraceParent};
use apcore::{
    CancelToken, StreamCompletionHandle, StreamEndReason, StreamSkipReason, StreamStepOutcome,
};

use crate::mcp::auth::middleware::AUTH_IDENTITY;
use crate::mcp::helpers::{ElicitResult, MCP_ELICIT_CALL_ID_KEY, MCP_ELICIT_KEY, MCP_PROGRESS_KEY};
use crate::mcp::server::approval_bridge::ApprovalBridge;
use crate::mcp::server::async_task_bridge::AsyncTaskBridge;
use crate::mcp::server::elicit_registry::ElicitGuard;
use crate::mcp::server::session::SessionRegistry;
use crate::mcp::server::transport::WIRE_CALL_CANCEL;

/// A boxed stream of result chunks from a streaming executor.
pub type StreamResult = StreamChunks<'static>;

/// A chunk stream that can borrow its executor.
pub type StreamChunks<'a> = Pin<Box<dyn Stream<Item = Result<Value, ExecutorError>> + Send + 'a>>;

/// Chunks and separate completion for the same execution.
pub type CompletedStream<'a> = (StreamChunks<'a>, StreamCompletionHandle);

type StreamOutcome = (Vec<ContentItem>, bool, Option<String>);

// ---------------------------------------------------------------------------
// Task 1: Executor trait
// ---------------------------------------------------------------------------

/// Errors returned by [`Executor`] methods.
#[derive(Debug, thiserror::Error)]
pub enum ExecutorError {
    /// A module execution failed with a structured error code.
    #[error("{message}")]
    Execution {
        code: String,
        message: String,
        details: Option<Value>,
    },
    /// Input validation failed.
    #[error("validation failed: {0}")]
    Validation(String),
    /// Any other error.
    #[error("{0}")]
    Other(#[from] Box<dyn std::error::Error + Send + Sync>),
}

/// A single field-level validation error.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationError {
    /// The field that failed validation (if applicable).
    pub field: Option<String>,
    /// Human-readable error message.
    pub message: String,
    /// Nested validation errors (e.g. for nested objects).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ValidationError>,
}

/// Result of validating module inputs.
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Whether the inputs are valid.
    pub valid: bool,
    /// Field-level errors (empty when `valid` is true).
    pub errors: Vec<ValidationError>,
    /// Whether this module requires human approval before execution.
    /// Surfaces from the apcore preflight gate so AI agents calling
    /// `validate_tool` can decide whether to surface the approval flow
    /// before invoking. [A-D-005]
    pub requires_approval: bool,
}

impl Default for ValidationResult {
    fn default() -> Self {
        Self {
            valid: true,
            errors: Vec::new(),
            requires_approval: false,
        }
    }
}

/// Abstraction over the apcore execution pipeline.
///
/// Provides async `call_async`, optional `stream`, and optional `validate`
/// methods. Object-safe so it can be used as `Box<dyn Executor>`.
#[async_trait]
pub trait Executor: Send + Sync {
    /// Execute a module by ID and return the result.
    ///
    /// `version_hint` optionally pins a module version for dispatch.
    async fn call_async(
        &self,
        module_id: &str,
        inputs: &Value,
        context: Option<&Value>,
        version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError>;

    /// Return a stream of result chunks for a module, or `None` if
    /// the executor does not support streaming.
    ///
    /// `version_hint` optionally pins the streamed module's version
    /// for parity with `call_async`. Pre-fix Rust dropped the hint on
    /// the streaming path; Python and TS both forward it. [A-D-030]
    fn stream(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<StreamResult> {
        None
    }

    /// Open one tracked invocation, or return `None` before execution when
    /// completion metadata is unavailable for the module.
    fn stream_with_completion<'a>(
        &'a self,
        _module_id: &str,
        _inputs: &Value,
        _context: &apcore::Context<Value>,
        _version_hint: Option<&str>,
    ) -> Option<CompletedStream<'a>> {
        None
    }

    /// Validate inputs for a module, or `None` if the executor does
    /// not support pre-execution validation.
    fn validate(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
    ) -> Option<ValidationResult> {
        None
    }

    /// Execute a module and return the result along with a pipeline trace.
    ///
    /// Returns `None` if the executor does not support tracing. When
    /// supported, returns `(result, trace)` where `trace` is a JSON
    /// value containing `strategy_name`, `total_duration_ms`, and `steps`.
    async fn call_with_trace(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: Option<&Value>,
        _version_hint: Option<&str>,
    ) -> Option<Result<(Value, Value), ExecutorError>> {
        None
    }

    /// Execute a module with the caller's typed apcore [`Context`], returning
    /// `None` when this executor cannot accept one.
    ///
    /// # Why a typed context is needed at all
    ///
    /// The rest of this trait is deliberately apcore-agnostic: it passes the
    /// context as JSON so a non-apcore executor can implement it. But JSON is
    /// a copy. apcore's `Context.data` is an `Arc<RwLock<..>>` shared by
    /// `clone()` and `child()` all the way down to the `ApprovalRequest` an
    /// `ApprovalHandler` receives, and that sharing is the only channel by
    /// which a per-call value written by the router can reach the handler.
    /// Serializing the context loses it — apcore's own docs note that
    /// deserialization creates a fresh `Arc`.
    ///
    /// Without this, `ApcoreExecutorAdapter` passed `None` for the context and
    /// apcore fabricated an anonymous one, so everything the router wrote (the
    /// elicit call id, and the resolved identity with it) was discarded before
    /// the approval gate ran. See [`crate::mcp::server::elicit_registry`].
    ///
    /// `want_trace` folds the traced and untraced paths into one method rather
    /// than doubling the trait. The returned trace is `Some` only when it was
    /// asked for and the executor produced one.
    ///
    /// [`Context`]: apcore::Context
    async fn call_typed(
        &self,
        _module_id: &str,
        _inputs: &Value,
        _context: &apcore::Context<Value>,
        _version_hint: Option<&str>,
        _want_trace: bool,
    ) -> Option<Result<(Value, Option<Value>), ExecutorError>> {
        None
    }

    /// Return the Core executor for governed discovery.
    fn discovery_executor(&self) -> Option<&apcore::Executor> {
        None
    }

    /// Return the descriptor-default version hint for `module_id`, if any.
    ///
    /// Used by [`ExecutionRouter::handle_call`] as the lowest-priority
    /// source in the spec's 3-source `version_hint` cascade (after
    /// `extras.version_hint` and `_meta.apcore.version`). [A-D-006]
    ///
    /// Default impl returns `None`. Real apcore-backed executors should
    /// override to return `descriptor.metadata.version_hint`.
    fn version_hint_default(&self, _module_id: &str) -> Option<String> {
        None
    }
}

// ---------------------------------------------------------------------------
// Task 2: deep_merge
// ---------------------------------------------------------------------------

/// Everything [`ExecutionRouter::build_context`] produces for one call.
///
/// `.3` owns the interaction scope for the life of the dispatch;
/// see [`ExecutionRouter::build_context`] for why a bare `_` reintroduces the
/// bug it exists to prevent.
type BuiltContext = (
    Value,
    HashMap<String, Box<dyn std::any::Any + Send + Sync>>,
    apcore::Context<Value>,
    InteractionGuard,
);

struct InteractionGuard {
    native_lifetime: Option<CancelToken>,
    _legacy_elicitation: Option<ElicitGuard>,
}

impl Drop for InteractionGuard {
    fn drop(&mut self) {
        if let Some(lifetime) = &self.native_lifetime {
            lifetime.cancel();
        }
    }
}

// Use the Core callback contract's ModuleError directly.
#[allow(clippy::result_large_err)]
async fn during_interaction<T>(
    lifetime: &CancelToken,
    operation: impl Future<Output = Result<T, apcore::ModuleError>>,
) -> Result<T, apcore::ModuleError> {
    tokio::select! {
        biased;
        () = lifetime.cancelled() => Err(apcore::ExecutionCancelledError::without_module(
            "The MCP tool call has completed",
        ).into()),
        result = operation => result,
    }
}

/// Build the per-call [`ElicitCallback`] that forwards to the MCP session.
///
/// Extracted because the callback is needed twice per call — once for the
/// legacy side-channel map and once for the registry an `ApprovalHandler`
/// reads — and the two must behave identically. A closure is not `Clone`, so
/// sharing one instance is not an option; sharing the constructor is.
fn make_elicit_callback(session: Arc<dyn SessionHandle>) -> crate::mcp::helpers::ElicitCallback {
    Box::new(move |message, requested_schema| {
        let session = Arc::clone(&session);
        Box::pin(async move {
            let schema = requested_schema.unwrap_or(serde_json::json!({}));
            match session.elicit_form(&message, &schema).await {
                Ok(result) => Some(result),
                Err(e) => {
                    tracing::warn!("Elicitation request failed: {e}");
                    None
                }
            }
        })
    })
}

fn native_elicitation_handler(
    session: Arc<dyn SessionHandle>,
    lifetime: CancelToken,
) -> apcore::ElicitationHandler {
    use crate::mcp::helpers::ElicitAction;
    use apcore::{ElicitationResult, ErrorCode, ModuleError};

    Arc::new(move |request| {
        let session = Arc::clone(&session);
        let lifetime = lifetime.clone();
        Box::pin(async move {
            let schema = request
                .requested_schema
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let reply = during_interaction(&lifetime, async {
                session
                    .elicit_form(&request.message, &schema)
                    .await
                    .map_err(|_| {
                        ModuleError::new(ErrorCode::GeneralInternalError, "MCP elicitation failed")
                    })
            })
            .await?;
            match reply.action {
                ElicitAction::Accept => match reply.content {
                    Some(Value::Object(content)) => Ok(ElicitationResult::Accept { content }),
                    None => Ok(ElicitationResult::Accept {
                        content: Default::default(),
                    }),
                    Some(_) => Err(ModuleError::invalid_input(
                        "MCP elicitation accepted without object content",
                    )),
                },
                ElicitAction::Decline => Ok(ElicitationResult::Decline),
                ElicitAction::Cancel => Ok(ElicitationResult::Cancel),
                ElicitAction::Unknown(_) => Err(ModuleError::invalid_input(
                    "MCP elicitation returned an unknown action",
                )),
            }
        })
    })
}

/// Maximum recursion depth for [`deep_merge`].
const DEEP_MERGE_MAX_DEPTH: usize = 32;

/// Recursively merge `overlay` into `base`, capped at [`DEEP_MERGE_MAX_DEPTH`].
///
/// When both sides have an object for the same key, the merge recurses.
/// All other types (arrays, scalars, null) are overwritten by `overlay`.
pub(crate) fn deep_merge(base: &Value, overlay: &Value, depth: usize) -> Value {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            if depth >= DEEP_MERGE_MAX_DEPTH {
                // Flat merge: overlay keys win, no further recursion.
                let mut merged = base_map.clone();
                for (k, v) in overlay_map {
                    merged.insert(k.clone(), v.clone());
                }
                return Value::Object(merged);
            }
            let mut merged = base_map.clone();
            for (k, v) in overlay_map {
                let new_val = match merged.get(k) {
                    Some(existing_val) => deep_merge(existing_val, v, depth + 1),
                    None => v.clone(),
                };
                merged.insert(k.clone(), new_val);
            }
            Value::Object(merged)
        }
        _ => overlay.clone(),
    }
}

// ---------------------------------------------------------------------------
// Task 3: Output formatting
// ---------------------------------------------------------------------------

/// A custom formatter that converts execution results into text.
///
/// Only called for `Value::Object` results. Must be `Send + Sync` so it
/// can be shared across async tasks.
pub type OutputFormatter =
    Box<dyn Fn(&Value) -> Result<String, Box<dyn std::error::Error>> + Send + Sync>;

/// Cloneable, shareable output-formatter closure for configuration structs
/// (which derive `Clone`). A `Box`-based [`OutputFormatter`] cannot be cloned,
/// so config surfaces hold an `Arc` variant and convert to a [`OutputFormatter`]
/// via [`shared_to_output_formatter`] when forwarding to the builder.
pub type SharedOutputFormatter =
    Arc<dyn Fn(&Value) -> Result<String, Box<dyn std::error::Error>> + Send + Sync>;

/// Wrap a [`SharedOutputFormatter`] into a boxed [`OutputFormatter`].
pub fn shared_to_output_formatter(shared: SharedOutputFormatter) -> OutputFormatter {
    Box::new(move |value| shared(value))
}

/// Built-in output formats supported by the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp-host", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// Standard JSON serialization (default).
    #[default]
    Json,
    /// RFC 4180 CSV via apcore-toolkit.
    Csv,
    /// JSON Lines via apcore-toolkit.
    Jsonl,
}

/// [B-RS-9] Paired with [`FromStr`](std::str::FromStr) so the value
/// round-trips through config surfaces instead of parsing one way only.
impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            OutputFormat::Json => "json",
            OutputFormat::Csv => "csv",
            OutputFormat::Jsonl => "jsonl",
        };
        f.write_str(s)
    }
}

impl std::str::FromStr for OutputFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "json" => Ok(OutputFormat::Json),
            "csv" => Ok(OutputFormat::Csv),
            "jsonl" => Ok(OutputFormat::Jsonl),
            _ => Err(format!("Unknown output format: {s}")),
        }
    }
}

// ---------------------------------------------------------------------------
// Task 4: Context construction types
// ---------------------------------------------------------------------------

/// Async function for sending MCP notifications (e.g. progress).
pub type SendNotificationFn = Arc<
    dyn Fn(
            Value,
        ) -> Pin<
            Box<dyn Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>> + Send>,
        > + Send
        + Sync,
>;

/// Handle to the MCP session for elicitation requests.
#[async_trait]
pub trait SessionHandle: Send + Sync {
    /// Whether this session can present an elicitation form.
    fn supports_elicitation(&self) -> bool {
        true
    }

    /// Send an elicitation form to the client and return the result.
    async fn elicit_form(
        &self,
        message: &str,
        requested_schema: &Value,
    ) -> Result<ElicitResult, Box<dyn std::error::Error + Send + Sync>>;
}

/// Progress token — either a string or integer as per MCP spec.
#[derive(Debug, Clone)]
pub enum ProgressToken {
    /// A string progress token.
    String(String),
    /// An integer progress token.
    Integer(i64),
}

/// Structured extra parameters extracted from the MCP call metadata.
pub struct CallExtra {
    /// Progress token for streaming notifications.
    pub progress_token: Option<ProgressToken>,
    /// Notification sender for progress updates.
    pub send_notification: Option<SendNotificationFn>,
    /// Session handle for elicitation.
    pub session: Option<Arc<dyn SessionHandle>>,
    /// Identity from auth middleware (JSON form, legacy).
    pub identity: Option<Value>,
    /// Typed identity from auth middleware for `apcore::Context` construction.
    pub typed_identity: Option<apcore::Identity>,
}

/// Convert a [`ProgressToken`] to a JSON [`Value`].
fn progress_token_to_value(token: &ProgressToken) -> Value {
    match token {
        ProgressToken::String(s) => Value::String(s.clone()),
        ProgressToken::Integer(i) => serde_json::json!(*i),
    }
}

// ---------------------------------------------------------------------------
// ExecutionRouter
// ---------------------------------------------------------------------------

/// A single piece of MCP content returned from a tool execution.
#[derive(Debug, Clone)]
pub struct ContentItem {
    /// Content type (e.g. "text", "image", "resource").
    pub content_type: String,
    /// The content payload.
    pub data: Value,
}

pub(crate) struct CoreDiscovery<'a> {
    executor: &'a apcore::Executor,
    context: apcore::Context<Value>,
}

impl CoreDiscovery<'_> {
    pub(crate) fn descriptor(&self, module_id: &str) -> Option<apcore::registry::ModuleDescriptor> {
        self.executor
            .get_callable_descriptor(module_id, None, Some(&self.context))
    }

    pub(crate) fn documentation(&self, module_id: &str) -> Option<String> {
        self.descriptor(module_id)?
            .documentation
            .filter(|text| !text.is_empty())
    }
}

struct LiveCallOutput {
    registration: Option<Arc<dyn apcore::Module>>,
    schema: Option<Value>,
    advertise: bool,
}

tokio::task_local! {
    static LIVE_CALL_OUTPUT: Option<Arc<LiveCallOutput>>;
}

pub(crate) enum WireOutputSchema {
    Configured,
    Live(Option<Value>),
}

impl WireOutputSchema {
    pub(crate) fn select<'a>(&'a self, configured: Option<&'a Value>) -> Option<&'a Value> {
        match self {
            Self::Configured => configured,
            Self::Live(schema) => schema.as_ref(),
        }
    }
}

/// Routes incoming MCP tool calls to the underlying apcore executor.
pub struct ExecutionRouter {
    executor: Option<Box<dyn Executor>>,
    validate_inputs: bool,
    redact_output: bool,
    /// When true, use `call_with_trace` (if available) and include pipeline
    /// trace data in the returned content.
    trace: bool,
    output_formatter: Option<OutputFormatter>,
    output_format: OutputFormat,
    /// Per-tool input schemas for `redact_sensitive` logging.
    /// Keys are tool names, values are their JSON Schema definitions.
    tool_schemas: HashMap<String, Value>,
    /// Per-tool output schemas for `redact_sensitive` output redaction.
    /// Keys are tool names, values are their output JSON Schema definitions.
    output_schemas: HashMap<String, Value>,
    /// Optional bridge for routing async-hinted modules and handling
    /// `__apcore_task_*` meta-tools.
    async_bridge: Option<Arc<AsyncTaskBridge>>,
    /// Optional bridge for handling the `__apcore_approval_check` meta-tool
    /// (Phase B async approval polling). Symmetric with `async_bridge`.
    approval_bridge: Option<Arc<ApprovalBridge>>,
    /// [B-002] Per-server `call_id → CancelToken` map. Populated on
    /// tool-call entry by handle_call(); consulted by cancel(call_id).
    /// Transport layer should forward inbound MCP
    /// `notifications/cancelled` to `router.cancel(call_id, reason)`.
    cancel_tokens: std::sync::Arc<std::sync::Mutex<HashMap<String, std::sync::Arc<CancelToken>>>>,
    /// Live MCP sessions, shared with the transport layer.
    ///
    /// [`extract_extra`](Self::extract_extra) consults it to turn the session
    /// id stamped onto an inbound message back into the connection that
    /// message arrived on. That lookup is what makes elicitation reachable
    /// from a transport-dispatched tool call: `CallExtra.session` used to be
    /// unconditionally `None` because a plain JSON `_meta` cannot carry a
    /// trait object, so no server-initiated request could ever be addressed.
    session_registry: Arc<SessionRegistry>,
}

/// [B-002] Maximum number of cancel-token entries (active + tombstones)
/// kept in the per-router map. When exceeded, oldest entries are evicted
/// in FIFO order to prevent unbounded growth from spam-cancel tombstones.
const CANCEL_TOKENS_MAX: usize = 4096;

// [B-002] Cancellation uses apcore's real `CancelToken` (imported above), not a
// local mirror. apcore::CancelToken is the same cooperative `AtomicBool` token
// (`Arc`-backed, `Clone`) and a strict superset of the previous local struct
// (it adds `check`/`check_for`/`reset`). Using the real type keeps the bridge
// from drifting and lets the token be threaded into `Context.cancel_token` so
// the executor pipeline and modules observe inbound `notifications/cancelled`.

/// RAII guard returned by [`ExecutionRouter::_cancel_guard`]. On drop,
/// releases the call_id slot from the router's cancel_tokens map so
/// the map doesn't grow unboundedly. [B-002]
struct CancelGuard {
    call_id: String,
    tokens: std::sync::Arc<std::sync::Mutex<HashMap<String, std::sync::Arc<CancelToken>>>>,
    execution_token: CancelToken,
    output_lease: Option<crate::mcp::stdio::CleanupLease>,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tokens.lock() {
            guard.remove(&self.call_id);
        }
        if let Some(lease) = &self.output_lease {
            lease.retain_execution(self.execution_token.clone());
        }
    }
}

impl ExecutionRouter {
    fn descriptor_version_hint(&self, name: &str) -> Option<String> {
        self.executor.as_ref()?.version_hint_default(name)
    }

    fn check_exact_runtime(&self, name: &str, version: Option<&str>) -> Result<bool, String> {
        let executor = self.executor.as_ref().and_then(|e| e.discovery_executor());
        let mut marked = false;
        if self
            .tool_schemas
            .get(name)
            .into_iter()
            .chain(self.output_schemas.get(name))
            .any(crate::exact_probe::requires_exact)
        {
            crate::exact_probe::verify_exact_numbers_runtime()?;
            if executor.is_none() {
                return Err("Exact numbers require a verifiable Core executor".into());
            }
            marked = true;
        }
        if let Some(executor) = executor {
            if crate::exact_probe::check_module_marked(executor, name, version)? {
                marked = true;
            }
        }
        Ok(marked)
    }

    pub(crate) fn core_discovery(&self) -> Option<CoreDiscovery<'_>> {
        let executor = self.executor.as_ref()?.discovery_executor()?;
        let context = AUTH_IDENTITY
            .try_with(Clone::clone)
            .ok()
            .flatten()
            .map_or_else(apcore::Context::anonymous, apcore::Context::new);
        Some(CoreDiscovery { executor, context })
    }

    /// Create a stub router for testing.
    ///
    /// The stub router does not execute any modules. Its `handle_call`
    /// method will panic if invoked (it is only used to verify handler
    /// wiring, not actual execution).
    pub fn stub() -> Self {
        Self {
            executor: None,
            validate_inputs: false,
            redact_output: true,
            trace: false,
            output_formatter: None,
            output_format: OutputFormat::Json,
            tool_schemas: HashMap::new(),
            output_schemas: HashMap::new(),
            async_bridge: None,
            approval_bridge: None,
            cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_registry: Arc::new(SessionRegistry::new()),
        }
    }

    /// Create a router without an executor but with optional formatter.
    ///
    /// Useful when the executor is not yet available (e.g. during startup)
    /// but the output formatter should be pre-configured.
    pub fn new_with_formatter(
        validate_inputs: bool,
        output_formatter: Option<OutputFormatter>,
    ) -> Self {
        Self {
            executor: None,
            validate_inputs,
            redact_output: true,
            trace: false,
            output_formatter,
            output_format: OutputFormat::Json,
            tool_schemas: HashMap::new(),
            output_schemas: HashMap::new(),
            async_bridge: None,
            approval_bridge: None,
            cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_registry: Arc::new(SessionRegistry::new()),
        }
    }

    /// Create a new router.
    ///
    /// # Arguments
    /// * `executor` - The executor to delegate tool calls to.
    /// * `validate_inputs` - Whether to validate tool inputs against their schema.
    /// * `output_formatter` - Optional custom output formatter.
    pub fn new(
        executor: Box<dyn Executor>,
        validate_inputs: bool,
        output_formatter: Option<OutputFormatter>,
    ) -> Self {
        Self {
            executor: Some(executor),
            validate_inputs,
            redact_output: true,
            trace: false,
            output_formatter,
            output_format: OutputFormat::Json,
            tool_schemas: HashMap::new(),
            output_schemas: HashMap::new(),
            async_bridge: None,
            approval_bridge: None,
            cancel_tokens: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            session_registry: Arc::new(SessionRegistry::new()),
        }
    }

    /// Set the output format to use for all tool responses.
    ///
    /// When set to `Csv` or `Jsonl`, automatically uses the corresponding
    /// formatter from `apcore-toolkit`. Takes precedence over any custom
    /// `output_formatter`.
    pub fn with_output_format(mut self, format: OutputFormat) -> Self {
        self.output_format = format;
        if format != OutputFormat::Json {
            self.output_formatter = Some(Self::resolve_builtin_formatter(format));
        }
        self
    }

    /// Internal: Resolve a built-in format name to an [`OutputFormatter`].
    fn resolve_builtin_formatter(format: OutputFormat) -> OutputFormatter {
        Box::new(move |value| {
            // Tabular formatters expect a slice of Maps.
            // Map the Value to a Vec of Maps.
            let rows: Vec<serde_json::Map<String, Value>> = match value {
                Value::Array(arr) => arr.iter().filter_map(|v| v.as_object().cloned()).collect(),
                Value::Object(obj) => vec![obj.clone()],
                _ => Vec::new(),
            };

            if rows.is_empty() {
                tracing::warn!(
                    "output_format={:?} requested but result is not tabular; falling back to JSON",
                    format
                );
                return Ok(serde_json::to_string(value)?);
            }

            match format {
                OutputFormat::Csv => Ok(crate::tabular::format_csv(&rows, false)),
                OutputFormat::Jsonl => Ok(crate::tabular::format_jsonl(&rows)),
                OutputFormat::Json => Ok(serde_json::to_string(value)?),
            }
        })
    }

    /// Set the tool schemas used for `redact_sensitive` logging.
    ///
    /// Keys are tool names, values are their JSON Schema definitions.
    /// When set, tool inputs are redacted before being logged at debug
    /// level, replacing values marked with `x-sensitive: true`.
    pub fn with_tool_schemas(mut self, schemas: HashMap<String, Value>) -> Self {
        self.tool_schemas = schemas;
        self
    }

    /// Set the output schemas used for `redact_sensitive` output redaction.
    ///
    /// Keys are tool names, values are their output JSON Schema definitions.
    /// When set and `redact_output` is true, tool outputs are redacted before
    /// formatting, replacing values marked with `x-sensitive: true`.
    pub fn with_output_schemas(mut self, schemas: HashMap<String, Value>) -> Self {
        self.output_schemas = schemas;
        self
    }

    /// Set whether to redact sensitive fields from tool outputs.
    ///
    /// When `true` (the default) and an output schema is registered for a
    /// tool, `apcore::redact_sensitive` is applied to the execution result
    /// before formatting.
    pub fn with_redact_output(mut self, redact: bool) -> Self {
        self.redact_output = redact;
        self
    }

    /// Set whether to include pipeline trace data in tool responses.
    ///
    /// When `true`, the router will attempt to use `call_with_trace` on the
    /// executor. If the executor supports tracing, the response will include
    /// an additional content item with the pipeline trace (strategy name,
    /// duration, steps). Defaults to `false`.
    pub fn with_trace(mut self, trace: bool) -> Self {
        self.trace = trace;
        self
    }

    /// Attach an [`AsyncTaskBridge`] so the router can route async-hinted
    /// modules through `AsyncTaskManager::submit` and service the reserved
    /// `__apcore_task_*` meta-tools.
    /// Wire an [`AsyncTaskBridge`] into the router for F-043 dispatch.
    ///
    /// Async-hinted module classification is performed dynamically at
    /// call time via `bridge.is_async_module_registered_self(tool_name)`,
    /// so newly-registered async modules (post-construction) are routed
    /// correctly. The pre-fix static `async_module_ids` set was stale on
    /// registry mutations and has been dropped. [A-D-031]
    pub fn with_async_bridge(mut self, bridge: Arc<AsyncTaskBridge>) -> Self {
        self.async_bridge = Some(bridge);
        self
    }

    /// Attach an [`ApprovalBridge`] so the router can service the reserved
    /// `__apcore_approval_check` meta-tool (Phase B async approval polling).
    ///
    /// Symmetric with [`with_async_bridge`](Self::with_async_bridge): when set,
    /// `handle_call` short-circuits the approval meta-tool to the bridge before
    /// any executor dispatch.
    pub fn with_approval_bridge(mut self, bridge: Arc<ApprovalBridge>) -> Self {
        self.approval_bridge = Some(bridge);
        self
    }

    pub(crate) fn supports_scoped_approval(&self) -> bool {
        self.approval_bridge
            .as_ref()
            .is_some_and(|bridge| bridge.supports_scoped_approval())
    }

    fn accepts_approval_resume_token(&self, tool_name: &str, token: &str) -> bool {
        if !crate::mcp::server::approval_bridge::has_tool_response_context()
            || ApprovalBridge::is_meta_tool(tool_name)
            || AsyncTaskBridge::is_reserved_id(tool_name)
            || token.trim().is_empty()
        {
            return false;
        }
        let governed = self
            .executor
            .as_ref()
            .and_then(|executor| executor.discovery_executor())
            .and_then(apcore::Executor::governed_config);
        if let Some(config) = governed {
            // Core checks the opaque credential against its final invocation
            // binding and consumes it atomically through the host handler.
            return config.approval_handler.is_some();
        }
        self.supports_scoped_approval()
            && crate::mcp::adapters::approval::resume_audit_id(token).is_some()
    }

    /// Cooperatively cancel an in-flight tool call. [B-002]
    ///
    /// Looks up the [`CancelToken`] registered for `call_id` in
    /// `handle_call` and calls `token.cancel()`. Modules executing
    /// inside the apcore pipeline that check `context.cancel_token`
    /// (when wired) will observe the cancellation. When `call_id` is
    /// unknown (cancel arrived before submit, or after the call
    /// completed), records a tombstone so a subsequent same-id submit
    /// immediately sees the cancellation.
    ///
    /// Returns `true` when an active token was found and cancelled;
    /// `false` when the `call_id` was unknown (tombstone recorded).
    /// For programmatic router calls. Wire-level cancellation uses the
    /// active JSON-RPC request ID and transport session.
    pub fn cancel_call(&self, call_id: &str, _reason: Option<&str>) -> bool {
        let mut guard = self.cancel_tokens.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(token) = guard.get(call_id) {
            token.cancel();
            return true;
        }
        let tombstone = std::sync::Arc::new(CancelToken::new());
        tombstone.cancel();
        guard.insert(call_id.to_string(), tombstone);
        Self::_evict_cancel_tokens_locked(&mut guard);
        false
    }

    /// Internal: register a CancelToken for `call_id` and return an RAII
    /// guard that releases the slot when dropped, plus a clone of the token
    /// to thread into the execution Context. The returned token shares the
    /// same cancellation state (`Arc<AtomicBool>` inside apcore::CancelToken)
    /// as the one held in the map, so `cancel_call` flips both. [B-002]
    fn _cancel_guard(&self, call_id: &str) -> (CancelGuard, CancelToken) {
        let token = Arc::new(
            WIRE_CALL_CANCEL
                .try_with(CancelToken::child)
                .unwrap_or_default(),
        );
        let mut guard = self.cancel_tokens.lock().unwrap_or_else(|p| p.into_inner());
        // Tombstone race: if a tombstone was recorded earlier via
        // cancel_call, propagate the cancelled state to the new token.
        if let Some(existing) = guard.get(call_id) {
            if existing.is_cancelled() {
                token.cancel();
            }
        }
        guard.insert(call_id.to_string(), std::sync::Arc::clone(&token));
        Self::_evict_cancel_tokens_locked(&mut guard);
        let cancel_token = (*token).clone();
        (
            CancelGuard {
                call_id: call_id.to_string(),
                tokens: std::sync::Arc::clone(&self.cancel_tokens),
                execution_token: cancel_token.clone(),
                output_lease: crate::mcp::stdio::cleanup_lease(),
            },
            cancel_token,
        )
    }

    /// [B-002] When the cancel-tokens map exceeds [`CANCEL_TOKENS_MAX`],
    /// drop already-cancelled tombstones first, then drop arbitrary
    /// entries until back within bounds. Active tokens (where the
    /// CancelGuard is still alive — strong-count > 1) are preferred to
    /// be kept; only cancelled tombstones are dropped first.
    fn _evict_cancel_tokens_locked(
        map: &mut std::sync::MutexGuard<'_, HashMap<String, std::sync::Arc<CancelToken>>>,
    ) {
        if map.len() <= CANCEL_TOKENS_MAX {
            return;
        }
        // Phase 1: drop cancelled tombstones (no live CancelGuard
        // referencing them — strong_count == 1, only the map holds it).
        let to_drop: Vec<String> = map
            .iter()
            .filter(|(_, tok)| tok.is_cancelled() && std::sync::Arc::strong_count(tok) == 1)
            .map(|(k, _)| k.clone())
            .take(map.len() - CANCEL_TOKENS_MAX)
            .collect();
        for k in to_drop {
            map.remove(&k);
        }
        // Phase 2: if still over the cap (rare — would mean lots of
        // simultaneously-active calls), drop arbitrary entries to
        // restore the bound. Strict in-flight calls get a stale
        // CancelGuard that no longer maps back, but the call still
        // completes (just no cancel possible).
        while map.len() > CANCEL_TOKENS_MAX {
            let key = map.keys().next().cloned();
            match key {
                Some(k) => {
                    map.remove(&k);
                }
                None => break,
            }
        }
    }

    /// Direct accessor used by tests and callers that need to cancel tasks
    /// on session disconnect.
    pub fn async_bridge(&self) -> Option<&Arc<AsyncTaskBridge>> {
        self.async_bridge.as_ref()
    }

    fn has_approval_input(tool_name: &str, arguments: &Value) -> bool {
        arguments.get("_approval_token").is_some()
            || (tool_name == crate::mcp::server::async_task_bridge::META_TOOL_SUBMIT
                && arguments
                    .get("arguments")
                    .and_then(|value| value.get("_approval_token"))
                    .is_some())
    }

    /// Redact sensitive fields from tool inputs for safe logging.
    ///
    /// If a schema is registered for `tool_name`, uses
    /// `apcore::redact_sensitive` to replace `x-sensitive` fields with
    /// `"***REDACTED***"`. Returns the original inputs unchanged when no
    /// schema is available.
    fn redact_inputs(&self, tool_name: &str, inputs: &Value) -> Value {
        let mut redacted = match self.tool_schemas.get(tool_name) {
            Some(schema) => apcore::redact_sensitive(inputs, schema),
            None => inputs.clone(),
        };
        if let Some(fields) = redacted.as_object_mut() {
            fields.remove("_approval_token");
        }
        redacted
    }

    fn live_call_output(&self, name: &str) -> Option<LiveCallOutput> {
        if AsyncTaskBridge::is_reserved_id(name) {
            return None;
        }
        let executor = self.executor.as_ref()?.discovery_executor()?;
        let registry = executor.registry();
        // This is internal execution metadata. A caller may know and invoke an
        // unlisted ID, in which case Core still makes the actual ACL decision.
        let registration = registry.get(name).ok().flatten();
        let descriptor = registry.get_definition(name).ok().flatten();
        let advertise = descriptor.as_ref().is_some_and(|descriptor| {
            descriptor.output_schema["type"] == "object"
                && !AsyncTaskBridge::is_async_module_descriptor(descriptor)
        });
        let schema = descriptor.map(|descriptor| descriptor.output_schema);
        Some(LiveCallOutput {
            registration,
            schema,
            advertise,
        })
    }

    fn current_call_output(&self, name: &str) -> bool {
        LIVE_CALL_OUTPUT
            .try_with(|binding| {
                let Some(binding) = binding else {
                    return true;
                };
                let current = self
                    .executor
                    .as_ref()
                    .and_then(|executor| executor.discovery_executor())
                    .and_then(|executor| executor.registry().get(name).ok().flatten());
                binding
                    .registration
                    .as_ref()
                    .zip(current.as_ref())
                    .is_some_and(|(selected, current)| Arc::ptr_eq(selected, current))
            })
            .unwrap_or(true)
    }

    /// Redact sensitive fields from tool output before formatting.
    ///
    /// If `redact_output` is enabled and an output schema is registered for
    /// `tool_name`, uses `apcore::redact_sensitive` to replace `x-sensitive`
    /// fields with `"***REDACTED***"`. Returns the original result unchanged
    /// when no schema is available or redaction is disabled.
    fn redact_output(&self, tool_name: &str, result: &Value) -> Value {
        if !self.redact_output {
            return result.clone();
        }
        if let Ok(Some(redacted)) = LIVE_CALL_OUTPUT.try_with(|output| {
            output.as_ref().map(|output| {
                output.schema.as_ref().map_or_else(
                    || result.clone(),
                    |schema| apcore::redact_sensitive(result, schema),
                )
            })
        }) {
            return redacted;
        }
        match self.output_schemas.get(tool_name) {
            Some(schema) => apcore::redact_sensitive(result, schema),
            None => result.clone(),
        }
    }

    /// Format an execution result into text for LLM consumption.
    ///
    /// Uses the configured `output_formatter` if set, otherwise falls back
    /// to `serde_json::to_string`. Built-in formatters (CSV, JSONL) are applied
    /// to both objects and arrays; custom formatters are applied to objects only.
    fn format_result(&self, result: &Value) -> String {
        if let Some(ref formatter) = self.output_formatter {
            let apply = result.is_object()
                || (result.is_array() && self.output_format != OutputFormat::Json);
            if apply {
                match formatter(result) {
                    Ok(text) => return text,
                    Err(e) => {
                        log_debug(format_args!(
                            "output_formatter failed, falling back to json: {e}"
                        ));
                    }
                }
            }
        }
        serde_json::to_string(result).unwrap_or_else(|_| "null".to_string())
    }

    // -----------------------------------------------------------------------
    // Task 6b: Preflight validation
    // -----------------------------------------------------------------------

    /// Validate a tool's arguments without executing the tool.
    ///
    /// Calls `executor.validate(tool_name, arguments)` if the executor
    /// supports pre-execution validation. Returns a structured JSON object:
    /// ```json
    /// { "valid": bool, "checks": [...], "requires_approval": bool }
    /// ```
    ///
    /// On unexpected errors, returns:
    /// ```json
    /// { "valid": false, "checks": [{"check": "unexpected", "message": "..."}] }
    /// ```
    pub async fn validate_tool(&self, tool_name: &str, arguments: &Value) -> Value {
        if let Err(error) = self.check_exact_runtime(tool_name, None) {
            return serde_json::json!({
                "valid":false, "checks":[{"check":"schema", "message":error}],
                "requires_approval":false
            });
        }
        let executor = match &self.executor {
            Some(e) => e,
            None => {
                return serde_json::json!({
                    "valid": false,
                    "checks": [{"check": "unexpected", "message": "No executor configured"}],
                    "requires_approval": false
                });
            }
        };

        // catch_unwind guards against panics from third-party executor
        // implementations — validation should never take down the server.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            executor.validate(tool_name, arguments, None)
        })) {
            Ok(Some(validation)) => {
                let checks: Vec<Value> = validation
                    .errors
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "check": e.field.as_deref().unwrap_or("general"),
                            "message": e.message,
                            "passed": false
                        })
                    })
                    .collect();
                // Propagate the executor's requires_approval flag so AI
                // agents querying validate_tool before invoking can decide
                // whether to surface the approval flow. [A-D-005]
                serde_json::json!({
                    "valid": validation.valid,
                    "checks": checks,
                    "requires_approval": validation.requires_approval,
                })
            }
            Ok(None) => {
                // Executor does not support validation — report as valid.
                serde_json::json!({
                    "valid": true,
                    "checks": [],
                    "requires_approval": false
                })
            }
            Err(_) => {
                serde_json::json!({
                    "valid": false,
                    "checks": [{"check": "unexpected", "message": "validation panicked"}],
                    "requires_approval": false
                })
            }
        }
    }

    // -----------------------------------------------------------------------
    // Task 7: Input validation
    // -----------------------------------------------------------------------

    /// Format validation errors into a human-readable string.
    ///
    /// Field errors are formatted as `"field: message"` and joined by `"; "`.
    /// Nested errors (sub-errors) are flattened. Errors without a field fall
    /// back to the message text alone.
    fn format_validation_errors(errors: &[ValidationError]) -> String {
        let parts: Vec<String> = errors
            .iter()
            .flat_map(|e| {
                if !e.errors.is_empty() {
                    e.errors
                        .iter()
                        .map(|sub| {
                            format!("{}: {}", sub.field.as_deref().unwrap_or("?"), sub.message)
                        })
                        .collect::<Vec<_>>()
                } else if let Some(ref field) = e.field {
                    vec![format!("{field}: {}", e.message)]
                } else {
                    vec![e.message.clone()]
                }
            })
            .collect();
        parts.join("; ")
    }

    // -----------------------------------------------------------------------
    // Task 8: handle_call orchestrator
    // -----------------------------------------------------------------------

    /// Handle an MCP tool call.
    ///
    /// Orchestrates the full execution flow:
    /// 1. Extract extras and build per-call context
    /// 2. Pre-execution input validation (when `validate_inputs` is true)
    /// 3. Select streaming vs non-streaming execution path
    /// 4. Return `(content_items, is_error, trace_id)`
    ///
    /// # Arguments
    /// * `tool_name` - The normalized MCP tool name.
    /// * `arguments` - The tool arguments as a JSON object.
    /// * `extra` - Additional MCP call metadata.
    ///
    /// # Returns
    /// A tuple of (content items, is_error flag, optional trace_id).
    pub async fn handle_call(
        &self,
        tool_name: &str,
        arguments: &Value,
        extra: Option<&Value>,
    ) -> (Vec<ContentItem>, bool, Option<String>) {
        self.handle_call_with_output_schema(tool_name, arguments, extra)
            .await
            .0
    }

    pub(crate) async fn handle_call_with_output_schema(
        &self,
        tool_name: &str,
        arguments: &Value,
        extra: Option<&Value>,
    ) -> (StreamOutcome, WireOutputSchema) {
        let dispatch = Box::pin(self.dispatch_call(tool_name, arguments, extra));
        self.with_call_output(tool_name, dispatch).await
    }

    // Keep the dispatch state on the heap before task-local wrappers capture it.
    // Inline propagation exhausts the default Windows main stack in debug builds.
    async fn with_call_output(
        &self,
        tool_name: &str,
        dispatch: Pin<Box<impl Future<Output = StreamOutcome>>>,
    ) -> (StreamOutcome, WireOutputSchema) {
        let output = self.live_call_output(tool_name).map(Arc::new);
        let result = LIVE_CALL_OUTPUT
            .scope(output.clone(), async {
                let outcome = dispatch.await;
                if !outcome.1 && !self.current_call_output(tool_name) {
                    return Self::changed_registration();
                }
                outcome
            })
            .await;
        let schema = output.map_or(WireOutputSchema::Configured, |output| {
            WireOutputSchema::Live(output.schema.as_ref().filter(|_| output.advertise).cloned())
        });
        (result, schema)
    }

    async fn dispatch_call(
        &self,
        tool_name: &str,
        arguments: &Value,
        extra: Option<&Value>,
    ) -> StreamOutcome {
        if Self::has_approval_input(tool_name, arguments) {
            return Self::stream_error("Approval credentials belong in request metadata".into());
        }
        // [B-002] Register a CancelToken for this call so an inbound MCP
        // `notifications/cancelled` (forwarded into `router.cancel_call(call_id)`)
        // cooperatively cancels in-flight work. call_id sourced from
        // extras.call_id, _meta.progressToken, or generated. Released
        // in `_release_cancel_token` at the end of this function via the
        // RAII guard.
        let call_id = extra
            .and_then(|v| v.get("call_id"))
            .and_then(|v| {
                v.as_str()
                    .map(String::from)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .or_else(|| {
                extra
                    .and_then(|v| v.get("_meta"))
                    .and_then(|v| v.get("progressToken"))
                    .and_then(|v| {
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    })
            })
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let (_cancel_guard, cancel_token) = self._cancel_guard(&call_id);

        if !ApprovalBridge::is_meta_tool(tool_name) {
            let redacted = self.redact_inputs(tool_name, arguments);
            tracing::debug!(
                tool = tool_name,
                inputs = %redacted,
                "Executing tool call"
            );
        }

        let credential = match extra.and_then(|extra| extra.get("approvalId")) {
            None => None,
            Some(value) => match value.as_str() {
                Some(token) if self.accepts_approval_resume_token(tool_name, token) => Some(token),
                _ => {
                    return Self::stream_error(
                        "Approval resumption is unavailable for this call".into(),
                    )
                }
            },
        };

        // Extract streaming helpers and identity from extra
        let (progress_token, send_notification, session, identity) = self.extract_extra(extra);

        // Resolve version_hint via the spec's 3-source cascade: [A-D-006]
        //   1. extras.version_hint (explicit SDK input or normalized wire metadata)
        //   2. extras._meta.apcore.version (wrapped metadata supplied by SDK callers)
        //   3. registry.get_definition(tool_name).metadata.version_hint
        //      (descriptor default, lowest)
        // Pre-fix Rust read only source #2.
        let version_hint: Option<String> = {
            // Source #1: extras.version_hint (snake_case) or .versionHint (camelCase)
            let from_extras = extra
                .and_then(|v| v.get("version_hint").or_else(|| v.get("versionHint")))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            // Source #2: extras._meta.apcore.version
            let from_meta = || {
                extra
                    .and_then(|v| v.get("_meta"))
                    .and_then(|v| v.get("apcore"))
                    .and_then(|v| v.get("version"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            };
            // Source #3: executor.version_hint_default(module_id) — proxies
            // descriptor.metadata.version_hint via the Executor trait.
            let from_descriptor = || self.descriptor_version_hint(tool_name);
            from_extras.or_else(from_meta).or_else(from_descriptor)
        };

        let exact_marked = match self.check_exact_runtime(tool_name, version_hint.as_deref()) {
            Ok(marked) => marked,
            Err(error) => return Self::stream_error(error),
        };
        // Parse W3C traceparent from `_meta.traceparent` (if present).
        let trace_parent = Self::extract_traceparent(extra);

        // Build per-call context with inherited trace_id when provided.
        let call_extra = CallExtra {
            progress_token,
            send_notification,
            session,
            identity,
            typed_identity: None,
        };
        // `_interaction_guard` keeps callbacks available for the
        // whole dispatch below. Binding it to a bare `_` would drop it here and
        // deregister the callback before the approval gate ever runs.
        let (context_value, _context_data, mut apcore_ctx, _interaction_guard) =
            Self::build_context_with_trace(&call_extra, trace_parent.clone(), Some(cancel_token));
        if let Some(key) = extra
            .and_then(|meta| {
                meta.pointer("/_meta/apcore/idempotency_key")
                    .or_else(|| meta.pointer("/apcore/idempotency_key"))
            })
            .and_then(Value::as_str)
        {
            apcore_ctx = apcore_ctx.with_idempotency_key(key);
        }

        // Short-circuit the `__apcore_approval_check` meta-tool via the
        // ApprovalBridge, when configured. Symmetric with the AsyncTaskBridge
        // dispatch below.
        if let Some(approval_bridge) = &self.approval_bridge {
            if ApprovalBridge::is_meta_tool(tool_name) {
                let (value, is_error) = if approval_bridge.supports_scoped_approval()
                    || apcore_ctx
                        .identity
                        .as_ref()
                        .and_then(apcore::Identity::authority_key)
                        .is_some()
                    || crate::mcp::server::approval_bridge::has_tool_response_context()
                {
                    approval_bridge
                        .check_wire_status(arguments, apcore_ctx.identity.as_ref())
                        .await
                } else {
                    approval_bridge.handle_meta_tool(tool_name, arguments).await
                };
                let result = if is_error {
                    Err(apcore::errors::ModuleError::new(
                        apcore::errors::ErrorCode::GeneralInvalidInput,
                        value
                            .get("error")
                            .and_then(|v| v.as_str())
                            .unwrap_or("approval check failed")
                            .to_string(),
                    ))
                } else {
                    Ok(value)
                };
                return Self::meta_tool_response(result, &apcore_ctx);
            }
        }

        // Short-circuit async-task meta-tools and async-routed modules via
        // the AsyncTaskBridge, when configured.
        if let Some(bridge) = &self.async_bridge {
            let progress_token_val = extra.and_then(|v| v.get("progressToken")).cloned();
            let session_key = extra
                .and_then(|v| v.get("sessionId"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            // A background task outlives the request's cancellation and
            // interaction guards. Carry only the request metadata it needs.
            let mut task_context = apcore::Context::builder()
                .identity(apcore_ctx.identity.clone())
                .trace_parent(trace_parent.clone())
                .build();
            task_context.trace_id.clone_from(&apcore_ctx.trace_id);
            if let Some(key) = apcore_ctx.idempotency_key() {
                task_context = task_context.with_idempotency_key(key);
            }
            // [A-D-220] Pass send_notification through so the bridge can
            // store it in its progress_senders map and fan out
            // `notifications/progress` via emit_progress(). Cloning the
            // Arc is cheap; the original sender remains available for the
            // non-bridge code paths below.
            let bridge_sender = call_extra.send_notification.as_ref().map(Arc::clone);
            if let Some(result) = bridge
                .handle_meta_tool_with_context(
                    tool_name,
                    arguments,
                    task_context.clone(),
                    progress_token_val.clone(),
                    bridge_sender.clone(),
                    session_key.as_deref(),
                )
                .await
            {
                return Self::meta_tool_response(result, &apcore_ctx);
            }
            // Async-hint dispatch: dynamic descriptor lookup against the
            // bridge's own registry. Catches modules registered AFTER
            // router construction (RegistryListener-driven dynamic-tool
            // registration) — the pre-fix static `async_module_ids` set
            // was frozen at startup and stale on mutations. [A-D-031]
            if bridge.is_async_module_registered_self(tool_name) {
                if credential.is_some() {
                    return Self::stream_error(
                        "Background tasks do not support approval resumption".into(),
                    );
                }
                let res = bridge
                    .submit_with_context(
                        tool_name,
                        arguments.clone(),
                        task_context,
                        progress_token_val,
                        bridge_sender,
                        session_key.as_deref(),
                    )
                    .await;
                // Wrap into the spec envelope `{task_id, status: "pending"}`
                // rather than serialising the full TaskInfo. [A-D-007] —
                // matches what the meta-tool path does in handle_submit.
                return Self::meta_tool_response(
                    res.map(|info| {
                        json!({
                            "task_id": info.task_id,
                            "status": "pending",
                        })
                    }),
                    &apcore_ctx,
                );
            }
        }

        // Re-extract after building context (we moved them into CallExtra)
        let (progress_token, send_notification, _, _) = self.extract_extra(extra);

        // Pre-execution validation. catch_unwind guards against panics from
        // third-party executor implementations (symmetric with validate_tool's
        // panic-safety) — a buggy validator must not bring down handle_call.
        // Marked exact requests must reach Core authorization before business
        // validation (C2).
        // [A-D-029]
        if self.validate_inputs && !exact_marked {
            if let Some(ref executor) = self.executor {
                let validate_result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        executor.validate(tool_name, arguments, Some(&context_value))
                    }));
                match validate_result {
                    Ok(Some(validation)) if !validation.valid => {
                        let detail = Self::format_validation_errors(&validation.errors);
                        return (
                            vec![ContentItem {
                                content_type: "text".into(),
                                data: Value::String(format!("Validation failed: {detail}")),
                            }],
                            true,
                            None,
                        );
                    }
                    Ok(Some(_)) => { /* valid, continue */ }
                    Ok(None) => { /* executor doesn't support validate, skip */ }
                    Err(_) => {
                        return (
                            vec![ContentItem {
                                content_type: "text".into(),
                                data: Value::String("Validation failed: validator panicked".into()),
                            }],
                            true,
                            None,
                        );
                    }
                }
            }
        }

        let resumed_arguments;
        let execution_arguments = if let Some(credential) = credential {
            let Some(mut fields) = arguments.as_object().cloned() else {
                return Self::stream_error("Tool arguments must be a JSON object".into());
            };
            fields.insert(
                "_approval_token".into(),
                Value::String(credential.to_owned()),
            );
            resumed_arguments = Value::Object(fields);
            &resumed_arguments
        } else {
            arguments
        };
        crate::mcp::server::approval_bridge::run_foreground_approval(
            tool_name,
            &apcore_ctx,
            self.dispatch_stream_or_call(
                tool_name,
                execution_arguments,
                &context_value,
                version_hint.as_deref(),
                &apcore_ctx,
                progress_token.as_ref().zip(send_notification.as_ref()),
            ),
        )
        .await
    }

    /// Read the session id the transport stamped onto an inbound message.
    ///
    /// Accepts both shapes the extra `Value` takes in practice: the
    /// `params._meta` object the transport dispatch path passes straight
    /// through, and the wrapper object an SDK caller builds with `_meta`
    /// nested inside it.
    fn session_id_from_extra(extra: Option<&Value>) -> Option<&str> {
        let extra = extra?;
        extra
            .get("sessionId")
            .or_else(|| extra.get("_meta").and_then(|meta| meta.get("sessionId")))
            .and_then(Value::as_str)
    }

    /// Extract progress_token, send_notification, session, and identity from
    /// the extra `Value`. Returns `(None, None, None, None)` when extra is
    /// `None`.
    ///
    /// Session transports stamp the live connection id on incoming messages.
    /// The registry provides the session for elicitation and, when there is a
    /// progress token, its sink for progress notifications.
    #[allow(clippy::type_complexity)]
    fn extract_extra(
        &self,
        extra: Option<&Value>,
    ) -> (
        Option<ProgressToken>,
        Option<SendNotificationFn>,
        Option<Arc<dyn SessionHandle>>,
        Option<Value>,
    ) {
        let identity = extra.and_then(|v| v.get("identity")).cloned();

        let progress_token = extra
            .and_then(|v| v.get("progressToken").or_else(|| v.get("progress_token")))
            .and_then(|v| {
                if let Some(s) = v.as_str() {
                    Some(ProgressToken::String(s.to_string()))
                } else {
                    v.as_i64().map(ProgressToken::Integer)
                }
            });

        let session =
            Self::session_id_from_extra(extra).and_then(|id| self.session_registry.get(id));
        let notify = session
            .as_ref()
            .filter(|_| progress_token.is_some())
            .map(|session| {
                let session = Arc::clone(session);
                let send: SendNotificationFn = Arc::new(move |mut message| {
                    let session = Arc::clone(&session);
                    // The registered transport sink owns the JSON-RPC wire.
                    message["jsonrpc"] = json!("2.0");
                    Box::pin(async move {
                        session.send_notification(message).await?;
                        Ok(())
                    })
                });
                send
            });
        (
            progress_token,
            notify,
            session.map(|session| -> Arc<dyn SessionHandle> { session }),
            identity,
        )
    }

    /// The registry of live sessions this router resolves elicitation through.
    ///
    /// The transport layer registers each connection here; handing out the
    /// `Arc` is how the two sides come to share one map without the transport
    /// needing a reference to the router.
    pub fn session_registry(&self) -> Arc<SessionRegistry> {
        Arc::clone(&self.session_registry)
    }

    /// Handle an MCP tool call with a typed `CallExtra`.
    ///
    /// This is the full-featured entry point that supports streaming,
    /// elicitation, and progress callbacks via the `CallExtra` struct.
    pub async fn handle_call_with_extra(
        &self,
        tool_name: &str,
        arguments: &Value,
        extra: Option<CallExtra>,
    ) -> (Vec<ContentItem>, bool, Option<String>) {
        let version_hint = self.descriptor_version_hint(tool_name);
        let exact_marked = match self.check_exact_runtime(tool_name, version_hint.as_deref()) {
            Ok(marked) => marked,
            Err(error) => return Self::stream_error(error),
        };
        if Self::has_approval_input(tool_name, arguments) {
            return Self::stream_error("Approval credentials belong in request metadata".into());
        }
        if !ApprovalBridge::is_meta_tool(tool_name) {
            let redacted = self.redact_inputs(tool_name, arguments);
            tracing::debug!(
                tool = tool_name,
                inputs = %redacted,
                "Executing tool call"
            );
        }

        let extra = extra.unwrap_or_else(|| CallExtra {
            progress_token: None,
            send_notification: None,
            session: None,
            identity: None,
            typed_identity: None,
        });

        // Build per-call context
        let (context_value, _context_data, apcore_ctx, _interaction_guard) =
            Self::build_context(&extra);

        // Pre-execution validation. catch_unwind guards against panics from
        // third-party executor implementations (symmetric with validate_tool's
        // panic-safety) — a buggy validator must not bring down handle_call.
        // Marked exact requests must reach Core authorization before business
        // validation (C2).
        // [A-D-029]
        if self.validate_inputs && !exact_marked {
            if let Some(ref executor) = self.executor {
                let validate_result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        executor.validate(tool_name, arguments, Some(&context_value))
                    }));
                match validate_result {
                    Ok(Some(validation)) if !validation.valid => {
                        let detail = Self::format_validation_errors(&validation.errors);
                        return (
                            vec![ContentItem {
                                content_type: "text".into(),
                                data: Value::String(format!("Validation failed: {detail}")),
                            }],
                            true,
                            None,
                        );
                    }
                    Ok(Some(_)) => { /* valid, continue */ }
                    Ok(None) => { /* executor doesn't support validate, skip */ }
                    Err(_) => {
                        return (
                            vec![ContentItem {
                                content_type: "text".into(),
                                data: Value::String("Validation failed: validator panicked".into()),
                            }],
                            true,
                            None,
                        );
                    }
                }
            }
        }

        let dispatch = Box::pin(
            self.dispatch_stream_or_call(
                tool_name,
                arguments,
                &context_value,
                version_hint.as_deref(),
                &apcore_ctx,
                extra
                    .progress_token
                    .as_ref()
                    .zip(extra.send_notification.as_ref()),
            ),
        );
        self.with_call_output(tool_name, dispatch).await.0
    }

    // -----------------------------------------------------------------------
    // Task 4: Context construction
    // -----------------------------------------------------------------------

    /// Build the ContentItem response for an async-bridge meta-tool result.
    ///
    /// Serialises the JSON result into a text content item, mapping
    /// apcore errors through the error mapper so the MCP client sees a
    /// protocol error payload. Returns the `trace_id` from the current
    /// apcore context so callers can attach `_meta.traceparent`.
    fn meta_tool_response(
        result: Result<Value, apcore::errors::ModuleError>,
        apcore_ctx: &apcore::Context<Value>,
    ) -> (Vec<ContentItem>, bool, Option<String>) {
        match result {
            Ok(value) => {
                let text = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string());
                (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String(text),
                    }],
                    false,
                    Some(apcore_ctx.trace_id.clone()),
                )
            }
            Err(err) => {
                let mapped = crate::mcp::adapters::errors::ErrorMapper::to_mcp_error(&err);
                let text = serde_json::to_string(&mapped).unwrap_or_else(|_| err.to_string());
                (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String(text),
                    }],
                    true,
                    Some(apcore_ctx.trace_id.clone()),
                )
            }
        }
    }

    /// Extract a W3C `TraceParent` from an MCP `_meta` value.
    ///
    /// Returns `None` when `_meta` is absent, when `_meta.traceparent` is
    /// missing, or when the string fails validation. Uses apcore's
    /// built-in header validation (W3C §2.2).
    pub fn extract_traceparent(extra: Option<&Value>) -> Option<TraceParent> {
        let raw = extra?.get("_meta")?.get("traceparent")?.as_str()?;
        let mut headers = HashMap::new();
        headers.insert("traceparent".to_string(), raw.to_string());
        TraceContext::extract(&headers)
    }

    /// Inject a `traceparent` header derived from an apcore `Context`
    /// into the `_meta` object returned to the MCP client.
    ///
    /// Returns a `Value::Object` with the `traceparent` field set, ready
    /// to be merged into the tool response's `_meta`.
    pub fn inject_traceparent_meta(apcore_ctx: &apcore::Context<Value>) -> Value {
        let headers = TraceContext::inject(apcore_ctx);
        match headers.get("traceparent") {
            Some(tp) => serde_json::json!({ "traceparent": tp }),
            None => Value::Object(serde_json::Map::new()),
        }
    }

    /// Build execution context with MCP callbacks and identity.
    ///
    /// Constructs a JSON context value and an `apcore::Context<Value>`.
    /// If callbacks are present, stores them under `MCP_PROGRESS_KEY` /
    /// `MCP_ELICIT_KEY` in both the side-channel data map (as actual
    /// callback objects) and in `apcore_ctx.data` (as marker values so
    /// modules can detect availability).
    ///
    /// Returns `(context_value, context_data, apcore_context, interaction_guard)`
    /// where `context_data` holds the callback objects that cannot be
    /// serialized into JSON, and `apcore_context` is the proper apcore
    /// `Context`.
    ///
    /// # The elicit guard MUST outlive the call
    ///
    /// `interaction_guard` owns the registry entry that
    /// [`MCP_ELICIT_CALL_ID_KEY`] in `apcore_context.data` points at. Dropping
    /// it deregisters the callback, so an approval handler running after that
    /// point resolves the id to nothing and rejects. Bind it for the whole
    /// dispatch (`let (.., _interaction_guard) = ...`) — never to a bare `_`, which
    /// drops immediately and reinstates exactly the bug this returns it to
    /// prevent.
    fn build_context(extra: &CallExtra) -> BuiltContext {
        Self::build_context_with_trace(extra, None, None)
    }

    /// Like [`build_context`] but inherits the W3C trace_id from
    /// `trace_parent` when provided, and threads `cancel_token` into the
    /// resulting Context so the executor pipeline and modules observe inbound
    /// MCP `notifications/cancelled`.
    /// Resolve the caller's identity for one tool call.
    ///
    /// Prefers the typed identity, then the JSON one carried in `extra`, then
    /// the `AUTH_IDENTITY` task-local bound by the auth middleware.
    ///
    /// [A-D-FA-7] Single source of truth. This resolution used to be spelled
    /// out in `build_context_with_trace` with all three tiers and again in the
    /// async-bridge branch of `handle_call` with only the JSON tier, so the
    /// same call could be authenticated for the executor and anonymous for the
    /// bridge.
    fn resolve_identity(extra: &CallExtra) -> Option<apcore::Identity> {
        extra
            .typed_identity
            .clone()
            .or_else(|| {
                extra
                    .identity
                    .as_ref()
                    .and_then(|v| serde_json::from_value::<apcore::Identity>(v.clone()).ok())
            })
            .or_else(|| AUTH_IDENTITY.try_with(|id| id.clone()).ok().flatten())
    }

    fn build_context_with_trace(
        extra: &CallExtra,
        trace_parent: Option<TraceParent>,
        cancel_token: Option<CancelToken>,
    ) -> BuiltContext {
        let mut data: HashMap<String, Box<dyn std::any::Any + Send + Sync>> = HashMap::new();
        let mut context_obj = serde_json::Map::new();

        let resolved_identity: Option<apcore::Identity> = Self::resolve_identity(extra);

        // Construct apcore::Context with or without identity.
        // When `trace_parent` is Some, use ContextBuilder so the incoming
        // W3C trace_id propagates into the Context (subject to apcore's
        // validation per PROTOCOL_SPEC §10.5).
        let mut apcore_ctx: apcore::Context<Value> = match (&resolved_identity, &trace_parent) {
            (Some(ident), Some(_)) => apcore::Context::<Value>::builder()
                .identity(Some(ident.clone()))
                .trace_parent(trace_parent.clone())
                .build(),
            (None, Some(_)) => apcore::Context::<Value>::builder()
                .trace_parent(trace_parent.clone())
                .build(),
            (Some(ident), None) => apcore::Context::new(ident.clone()),
            (None, None) => apcore::Context::anonymous(),
        };

        // Thread the inbound cancel token into the Context so the executor
        // pipeline (which checks `context.cancel_token`) and modules observe
        // MCP `notifications/cancelled`. Set at construction time — before the
        // Context enters the pipeline — so this is not the post-dispatch
        // mutation anti-pattern. Matches apcore-mcp-python / -typescript, which
        // pass `cancel_token` into `Context.create()`. Field assignment (rather
        // than the builder) keeps all four construction branches above intact,
        // preserving their `data`/identity initialization semantics.
        apcore_ctx.cancel_token = cancel_token;

        let has_progress = extra.progress_token.is_some() && extra.send_notification.is_some();
        let has_elicit = extra.session.is_some();
        let native_session = extra
            .session
            .as_ref()
            .filter(|session| session.supports_elicitation());
        let lifetime = (has_progress || native_session.is_some()).then(CancelToken::new);

        // Inject progress callback
        if let (Some(token), Some(send_notification), Some(lifetime)) = (
            &extra.progress_token,
            &extra.send_notification,
            lifetime.as_ref(),
        ) {
            let token = token.clone();
            let sn = Arc::clone(send_notification);
            let progress_cb = Arc::new(
                move |progress: f64,
                      total: Option<f64>,
                      message: Option<String>|
                      -> Pin<Box<dyn Future<Output = ()> + Send>> {
                    let token_val = progress_token_to_value(&token);
                    let sn = Arc::clone(&sn);
                    Box::pin(async move {
                        let mut params = serde_json::Map::new();
                        params.insert("progressToken".to_string(), token_val);
                        params.insert("progress".to_string(), serde_json::json!(progress));
                        params.insert(
                            "total".to_string(),
                            total
                                .map(|t| serde_json::json!(t))
                                .unwrap_or(serde_json::json!(0)),
                        );
                        if let Some(msg) = message {
                            params.insert("message".to_string(), Value::String(msg));
                        }
                        let notification = serde_json::json!({
                            "method": "notifications/progress",
                            "params": Value::Object(params),
                        });
                        if let Err(e) = sn(notification).await {
                            log_debug(format_args!("Failed to send progress notification: {e}"));
                        }
                    })
                },
            );
            let legacy = Arc::clone(&progress_cb);
            let legacy_callback: crate::mcp::helpers::ProgressCallback =
                Box::new(move |progress, total, message| legacy(progress, total, message));
            data.insert(MCP_PROGRESS_KEY.to_string(), Box::new(legacy_callback));
            let lifetime = lifetime.clone();
            apcore_ctx = apcore_ctx.with_progress_reporter(Some(Arc::new(move |update| {
                let callback = Arc::clone(&progress_cb);
                let lifetime = lifetime.clone();
                Box::pin(async move {
                    during_interaction(&lifetime, async move {
                        callback(update.progress, update.total, update.message).await;
                        Ok(())
                    })
                    .await
                })
            })));
        }

        // Inject elicit callback.
        //
        // The legacy callbacks serve two consumers. The side-channel
        // `data` map is the historical home and is typed
        // `Box<dyn Any>`, which no apcore surface can read. The registry copy
        // is the one an `ApprovalHandler` can actually reach: it is addressed
        // by the id written into `apcore_ctx.data` below, and the returned
        // guard keeps it alive for exactly this call.
        let mut elicit_guard: Option<ElicitGuard> = None;
        if let Some(ref session) = extra.session {
            data.insert(
                MCP_ELICIT_KEY.to_string(),
                Box::new(make_elicit_callback(Arc::clone(session))),
            );
            elicit_guard = Some(crate::mcp::server::elicit_registry::register(
                make_elicit_callback(Arc::clone(session)),
            ));
        }
        if let (Some(session), Some(lifetime)) = (native_session, lifetime.as_ref()) {
            apcore_ctx = apcore_ctx.with_elicitation_handler(Some(native_elicitation_handler(
                Arc::clone(session),
                lifetime.clone(),
            )));
        }

        // Retain the legacy availability markers and approval handle.
        // Native callbacks live in the Context's local attachments.
        {
            let mut shared = apcore_ctx.data.write();
            if has_progress {
                shared.insert(MCP_PROGRESS_KEY.to_string(), serde_json::json!("available"));
            }
            if has_elicit {
                shared.insert(MCP_ELICIT_KEY.to_string(), serde_json::json!("available"));
            }
            // The handle an ApprovalHandler exchanges for the real callback.
            // `"available"` above says elicitation exists; this says how to
            // perform one. Written only when a callback was actually
            // registered, so a stale id can never be present without a live
            // entry behind it.
            if let Some(ref guard) = elicit_guard {
                shared.insert(
                    MCP_ELICIT_CALL_ID_KEY.to_string(),
                    Value::String(guard.id().to_string()),
                );
            }
        }

        // Set identity in JSON context (legacy path)
        if let Some(ref identity) = extra.identity {
            context_obj.insert("identity".to_string(), identity.clone());
        } else if let Some(ref identity) = resolved_identity {
            // Serialize the resolved identity into the JSON context
            if let Ok(val) = serde_json::to_value(identity) {
                context_obj.insert("identity".to_string(), val);
            }
        }

        // Set trace_id (use the one from apcore_ctx for consistency)
        context_obj.insert(
            "trace_id".to_string(),
            Value::String(apcore_ctx.trace_id.clone()),
        );

        (
            Value::Object(context_obj),
            data,
            apcore_ctx,
            InteractionGuard {
                native_lifetime: lifetime,
                _legacy_elicitation: elicit_guard,
            },
        )
    }

    // -----------------------------------------------------------------------
    // Task 5: Non-streaming path
    // -----------------------------------------------------------------------

    /// Build error text from an `ExecutorError`, appending AI guidance when
    /// available.
    fn build_error_text(error: &ExecutorError) -> String {
        match error {
            ExecutorError::Execution {
                code: _,
                message,
                details,
            } => {
                let mut text = message.clone();
                // Check details for guidance fields
                if let Some(ref d) = details {
                    let guidance_keys = ["retryable", "aiGuidance", "userFixable", "suggestion"];
                    let guidance: serde_json::Map<String, Value> = guidance_keys
                        .iter()
                        .filter_map(|&k| d.get(k).map(|v| (k.to_string(), v.clone())))
                        .collect();
                    if !guidance.is_empty() {
                        text = format!(
                            "{text}\n\n{}",
                            serde_json::to_string(&guidance).unwrap_or_default()
                        );
                    }
                }
                text
            }
            ExecutorError::Validation(msg) => format!("Validation failed: {msg}"),
            ExecutorError::Other(e) => e.to_string(),
        }
    }

    /// Render a [`Executor::call_typed`] outcome into the MCP content shape.
    ///
    /// Mirrors the two render blocks of the untyped paths: success formats and
    /// redacts the result, a trace (when one was produced) is appended as a
    /// `trace` content item, and an error becomes an `is_error` text item.
    fn render_call_outcome(
        &self,
        tool_name: &str,
        outcome: Result<(Value, Option<Value>), ExecutorError>,
        context: Option<&Value>,
    ) -> (Vec<ContentItem>, bool, Option<String>) {
        match outcome {
            Ok((result, trace)) => {
                if !self.current_call_output(tool_name) {
                    return Self::changed_registration();
                }
                let redacted_result = self.redact_output(tool_name, &result);
                let text = self.format_result(&redacted_result);
                let mut content = vec![ContentItem {
                    content_type: "text".into(),
                    data: Value::String(text),
                }];
                if let Some(trace) = trace {
                    content.push(ContentItem {
                        content_type: "trace".into(),
                        data: trace,
                    });
                }
                let trace_id = context
                    .and_then(|c| c.get("trace_id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                (content, false, trace_id)
            }
            Err(error) => {
                log_error(format_args!(
                    "handle_call typed error for {tool_name}: {error}"
                ));
                let text = Self::build_error_text(&error);
                (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String(text),
                    }],
                    true,
                    None,
                )
            }
        }
    }

    /// `apcore_ctx` carries the typed context to [`Executor::call_typed`]. It
    /// is `None` only on paths that have no apcore context to give (the
    /// convenience `handle_call_async` wrapper and its tests); the real
    /// `tools/call` dispatch always supplies one, because the elicit call id
    /// and the resolved identity live in it and nowhere else.
    async fn handle_call_async_with_hint(
        &self,
        tool_name: &str,
        arguments: &Value,
        context: Option<&Value>,
        version_hint: Option<&str>,
        apcore_ctx: Option<&apcore::Context<Value>>,
    ) -> (Vec<ContentItem>, bool, Option<String>) {
        let executor = match &self.executor {
            Some(e) => e,
            None => {
                return (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String("No executor configured".into()),
                    }],
                    true,
                    None,
                );
            }
        };

        // Typed-context path. Preferred whenever the caller has an apcore
        // Context, because it is the only dispatch that preserves the shared
        // `data` map the approval gate reads.
        //
        // Wrapped in the same panic guard as `call_async` below [A-D-029]:
        // this is now the primary production dispatch, so a panicking executor
        // impl reaching the caller as a lost connection instead of an
        // `is_error` result would be a regression in exactly the path that
        // matters most.
        use futures::FutureExt;
        if let Some(ctx) = apcore_ctx {
            let typed_future = std::panic::AssertUnwindSafe(executor.call_typed(
                tool_name,
                arguments,
                ctx,
                version_hint,
                self.trace,
            ));
            match typed_future.catch_unwind().await {
                Ok(Some(typed_result)) => {
                    return self.render_call_outcome(tool_name, typed_result, context)
                }
                // `None` means this executor cannot take a typed context; fall
                // through to the untyped paths below.
                Ok(None) => {}
                Err(_panic) => {
                    log_error(format_args!(
                        "handle_call: executor panicked for {tool_name}"
                    ));
                    return (
                        vec![ContentItem {
                            content_type: "text".into(),
                            data: Value::String(format!(
                                "Internal error: executor panicked while invoking {tool_name}"
                            )),
                        }],
                        true,
                        None,
                    );
                }
            }
        }

        // When trace mode is enabled, attempt call_with_trace first.
        if self.trace {
            if let Some(trace_result) = executor
                .call_with_trace(tool_name, arguments, context, version_hint)
                .await
            {
                return match trace_result {
                    Ok((result, trace)) => {
                        let redacted_result = self.redact_output(tool_name, &result);
                        let text = self.format_result(&redacted_result);
                        let mut content = vec![ContentItem {
                            content_type: "text".into(),
                            data: Value::String(text),
                        }];
                        // Attach compact trace as side-channel content for
                        // routers/tests that want it inline. The factory
                        // maps it into `_meta.trace` via `last_trace()`.
                        content.push(ContentItem {
                            content_type: "trace".into(),
                            data: trace.clone(),
                        });
                        let trace_id = context
                            .and_then(|c| c.get("trace_id"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        (content, false, trace_id)
                    }
                    Err(error) => {
                        log_error(format_args!(
                            "handle_call trace error for {tool_name}: {error}"
                        ));
                        let text = Self::build_error_text(&error);
                        (
                            vec![ContentItem {
                                content_type: "text".into(),
                                data: Value::String(text),
                            }],
                            true,
                            None,
                        )
                    }
                };
            }
            // Executor does not support call_with_trace; fall through to normal path.
            log_debug(format_args!(
                "Trace enabled but executor does not support call_with_trace for {tool_name}, \
                 falling back to call_async"
            ));
        }

        // Symmetric panic-safety with validate_tool / handle_call's
        // pre-execution validate guard. A panicking third-party executor
        // impl must NOT bring down the call; convert to an is_error result.
        // Uses futures::FutureExt::catch_unwind to catch panics across
        // .await points — std::panic::catch_unwind cannot catch async
        // panics on its own. [A-D-029]
        let call_future = std::panic::AssertUnwindSafe(executor.call_async(
            tool_name,
            arguments,
            context,
            version_hint,
        ));
        match call_future.catch_unwind().await {
            Ok(Ok(result)) => {
                let redacted_result = self.redact_output(tool_name, &result);
                let text = self.format_result(&redacted_result);
                let content = vec![ContentItem {
                    content_type: "text".into(),
                    data: Value::String(text),
                }];
                let trace_id = context
                    .and_then(|c| c.get("trace_id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                (content, false, trace_id)
            }
            Ok(Err(error)) => {
                log_error(format_args!("handle_call error for {tool_name}: {error}"));
                let text = Self::build_error_text(&error);
                (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String(text),
                    }],
                    true,
                    None,
                )
            }
            Err(_panic) => {
                log_error(format_args!(
                    "handle_call: executor panicked for {tool_name}"
                ));
                (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String(format!(
                            "Internal error: executor panicked while invoking {tool_name}"
                        )),
                    }],
                    true,
                    None,
                )
            }
        }
    }

    // -----------------------------------------------------------------------
    // Task 6: Streaming path
    // -----------------------------------------------------------------------

    // TODO(apcore>=0.19): streaming traces (stream_with_trace) not exposed
    // by apcore 0.18; when available, capture step traces during streaming
    // and attach them to `_meta.trace` like the non-streaming path.

    async fn dispatch_stream_or_call(
        &self,
        tool_name: &str,
        arguments: &Value,
        context: &Value,
        version_hint: Option<&str>,
        apcore_ctx: &apcore::Context<Value>,
        progress: Option<(&ProgressToken, &SendNotificationFn)>,
    ) -> StreamOutcome {
        let tracked = Self::guard_stream(tool_name, async {
            let (chunks, completion) = self.executor.as_ref()?.stream_with_completion(
                tool_name,
                arguments,
                apcore_ctx,
                version_hint,
            )?;
            Some(
                self.consume_stream(
                    tool_name,
                    chunks,
                    Some(completion),
                    progress,
                    Some(context),
                    apcore_ctx.cancel_token.as_ref(),
                )
                .await,
            )
        })
        .await;
        if let Some(outcome) = tracked {
            return outcome;
        }
        if let Some((token, send)) = progress {
            return self
                .handle_stream(
                    tool_name,
                    arguments,
                    token,
                    send,
                    Some(context),
                    version_hint,
                    Some(apcore_ctx),
                )
                .await;
        }
        self.handle_call_async_with_hint(
            tool_name,
            arguments,
            Some(context),
            version_hint,
            Some(apcore_ctx),
        )
        .await
    }

    /// Streaming execution via executor.stream().
    ///
    /// Iterates the async stream, sends progress notifications for each
    /// chunk, accumulates results via deep merge, and returns the final
    /// result. Falls back to non-streaming if the executor returns `None`.
    // Eight parameters, one over clippy's threshold. The alternative is a
    // parameter struct whose only purpose is to satisfy the lint: every
    // argument here is genuinely independent, and the file already carries the
    // same judgement on `extract_extra`. `apcore_ctx` is the newest and the
    // one that must not be dropped — see `handle_call_async_with_hint`.
    #[allow(clippy::too_many_arguments)]
    async fn handle_stream(
        &self,
        tool_name: &str,
        arguments: &Value,
        progress_token: &ProgressToken,
        send_notification: &SendNotificationFn,
        context: Option<&Value>,
        version_hint: Option<&str>,
        apcore_ctx: Option<&apcore::Context<Value>>,
    ) -> StreamOutcome {
        let executor = match &self.executor {
            Some(e) => e,
            None => {
                return (
                    vec![ContentItem {
                        content_type: "text".into(),
                        data: Value::String("No executor configured".into()),
                    }],
                    true,
                    None,
                );
            }
        };

        let legacy = Self::guard_stream(tool_name, async {
            let stream = executor.stream(tool_name, arguments, context, version_hint)?;
            Some(
                self.consume_stream(
                    tool_name,
                    stream,
                    None,
                    Some((progress_token, send_notification)),
                    context,
                    apcore_ctx.and_then(|ctx| ctx.cancel_token.as_ref()),
                )
                .await,
            )
        })
        .await;
        if let Some(outcome) = legacy {
            return outcome;
        }
        // Legacy custom executors may have neither streaming API.
        self.handle_call_async_with_hint(tool_name, arguments, context, version_hint, apcore_ctx)
            .await
    }

    async fn guard_stream(
        tool_name: &str,
        stream: impl std::future::Future<Output = Option<StreamOutcome>>,
    ) -> Option<StreamOutcome> {
        use futures::FutureExt;
        match std::panic::AssertUnwindSafe(stream).catch_unwind().await {
            Ok(outcome) => outcome,
            Err(_) => {
                tracing::error!(tool_name, "streaming executor panicked");
                Some(Self::stream_error("Streaming executor panicked.".into()))
            }
        }
    }

    async fn consume_stream(
        &self,
        tool_name: &str,
        mut stream: StreamChunks<'_>,
        completion: Option<StreamCompletionHandle>,
        progress: Option<(&ProgressToken, &SendNotificationFn)>,
        context: Option<&Value>,
        cancel_token: Option<&CancelToken>,
    ) -> StreamOutcome {
        use tokio_stream::StreamExt;
        let mut accumulated = Value::Object(serde_json::Map::new());
        let mut chunk_index: usize = 0;

        let stream_error = loop {
            match stream.next().await {
                Some(Ok(chunk)) => {
                    // Per-chunk redaction MUST happen before the chunk is
                    // serialized into the progress notification — otherwise
                    // x-sensitive credentials emitted mid-stream leak to
                    // the MCP client even though the final accumulated
                    // value is later redacted. Mirrors Python's
                    // _handle_stream invariant. [A-D-003]
                    if let Some((progress_token, send_notification)) = progress {
                        if !self.current_call_output(tool_name) {
                            return Self::changed_registration();
                        }
                        let safe_chunk = self.redact_output(tool_name, &chunk);
                        let notification = serde_json::json!({
                            "method": "notifications/progress",
                            "params": {
                                "progressToken": progress_token_to_value(progress_token),
                                "progress": chunk_index + 1,
                                "total": null,
                                "message": serde_json::to_string(&safe_chunk).unwrap_or_default(),
                            }
                        });
                        let send = send_notification(notification);
                        let sent = match cancel_token {
                            Some(token) => tokio::select! {
                                biased;
                                // The sink can wait for queue capacity while the
                                // Core stream is suspended between chunks.
                                _ = token.cancelled() => {
                                    break Some(
                                        "Streaming execution cancelled (EXECUTION_CANCELLED).".into(),
                                    );
                                }
                                result = send => result,
                            },
                            None => send.await,
                        };
                        if let Err(e) = sent {
                            log_debug(format_args!("Failed to send progress notification: {e}"));
                        }
                    }

                    // The local legacy policy is only for custom executors
                    // without completion, never for a tracked Core stream.
                    if completion.is_none() {
                        accumulated = deep_merge(&accumulated, &chunk, 0);
                    }
                    chunk_index += 1;
                }
                Some(Err(error)) => {
                    log_error(format_args!(
                        "handle_call stream error for {tool_name}: {error}"
                    ));
                    break Some(Self::build_error_text(&error));
                }
                None => break None,
            }
        };
        drop(stream);

        if let Some(completion) = completion {
            let completion = completion.await;
            let code = Self::stream_completion_error(&completion);
            super::audit_response::observe_completion(&completion, code);
            if let Some(text) = stream_error {
                return Self::stream_error(text);
            }
            if let Some(code) = code {
                return Self::stream_error(format!("Streaming completion failed ({code})."));
            }
            let Some(output) = completion.output else {
                return Self::stream_error("Streaming completion produced no output.".to_string());
            };
            accumulated = output;
        } else if let Some(text) = stream_error {
            return Self::stream_error(text);
        }
        if !self.current_call_output(tool_name) {
            return Self::changed_registration();
        }
        let redacted_accumulated = self.redact_output(tool_name, &accumulated);
        let text = self.format_result(&redacted_accumulated);
        let content = vec![ContentItem {
            content_type: "text".into(),
            data: Value::String(text),
        }];
        let trace_id = context
            .and_then(|c| c.get("trace_id"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        (content, false, trace_id)
    }

    fn stream_completion_error(completion: &apcore::StreamCompletion) -> Option<&str> {
        if completion.audit_status == Some(apcore::AuditStatus::PostCommitFailed) {
            return Some("AUDIT_POST_COMMIT_FAILED");
        }
        let step_failed = |step| {
            matches!(
                step,
                StreamStepOutcome::Failed { .. }
                    | StreamStepOutcome::Skipped {
                        reason: StreamSkipReason::NotReached
                    }
            )
        };
        let after_failed = step_failed(completion.middleware_after)
            && !matches!(
                completion.middleware_after,
                StreamStepOutcome::Failed {
                    disposition: apcore::StreamFailureDisposition::Ignored
                }
            );
        match completion.reason {
            StreamEndReason::Completed if step_failed(completion.output_validation) => {
                Some("SCHEMA_VALIDATION_ERROR")
            }
            StreamEndReason::Completed if after_failed => Some("MODULE_EXECUTE_ERROR"),
            StreamEndReason::Completed => None,
            StreamEndReason::Cancelled | StreamEndReason::ConsumerClosed => {
                Some("EXECUTION_CANCELLED")
            }
            StreamEndReason::TimedOut => Some("MODULE_TIMEOUT"),
            StreamEndReason::Failed => Some(
                completion
                    .error_code
                    .as_deref()
                    .unwrap_or("MODULE_EXECUTE_ERROR"),
            ),
        }
    }

    fn changed_registration() -> StreamOutcome {
        Self::stream_error("The tool registration changed during this call.".into())
    }

    fn stream_error(text: String) -> StreamOutcome {
        (
            vec![ContentItem {
                content_type: "text".into(),
                data: Value::String(text),
            }],
            true,
            None,
        )
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests;

surface_message_loggers!(log_debug => debug, log_error => error);
