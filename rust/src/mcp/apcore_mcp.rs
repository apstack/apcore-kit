//! APCoreMCP — unified bridge class.
//!
//! Provides builder-pattern construction and the main `serve` / `async_serve`
//! entry points that wire an apcore registry+executor to an MCP server.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use serde_json::Value;

use apcore::approval::ApprovalHandler;
use apcore::executor::{Executor, ExecutorSettings};
use apcore::registry::registry::Registry;

use crate::mcp::auth::protocol::Authenticator;
#[cfg(feature = "mcp-openai")]
use crate::mcp::converters::openai::OpenAIConverter;
use crate::mcp::explorer::{create_explorer_mount, ExplorerConfig, ToolInfo};
use crate::mcp::server::factory::MCPServerFactory;
use crate::mcp::server::listener::RegistryListener;
use crate::mcp::server::router::{
    CompletedStream, ExecutionRouter, ExecutorError, OutputFormatter,
};
use crate::mcp::server::server::{MCPServer, ServerHandler};
use crate::mcp::server::transport::{MetricsExporter, TransportManager};
use crate::mcp::server::types::{InitializationOptions, Tool};

// ---- BackendSource enum -----------------------------------------------------

/// Describes the source of the apcore backend.
///
/// This replaces the Python polymorphic `str | Path | Registry | Executor`
/// constructor parameter with a typed enum.
///
/// # Examples
///
/// ```
/// use apcore::registry::registry::Registry;
/// use apcore_kit::mcp::apcore_mcp::BackendSource;
/// use std::sync::Arc;
///
/// let source: BackendSource = Arc::new(Registry::new()).into();
/// ```
pub enum BackendSource {
    /// Legacy directory input. Builders reject it because Rust modules must
    /// be registered in a compiled host.
    ExtensionsDir(PathBuf),
    /// A pre-built [`Registry`] instance.
    Registry(Arc<Registry>),
    /// A pre-built [`Executor`] instance (which contains its own registry).
    Executor(Arc<Executor>),
    /// A Core entry with immutable authorization scope for network serving.
    BoundEntry(Arc<apcore::entry::BoundEntry>),
}

impl std::fmt::Debug for BackendSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExtensionsDir(path) => f.debug_tuple("ExtensionsDir").field(path).finish(),
            Self::Registry(_) => f.write_str("Registry"),
            Self::Executor(_) => f.write_str("Executor"),
            Self::BoundEntry(entry) => f.debug_tuple("BoundEntry").field(entry.scope()).finish(),
        }
    }
}

impl From<Arc<apcore::entry::BoundEntry>> for BackendSource {
    fn from(entry: Arc<apcore::entry::BoundEntry>) -> Self {
        Self::BoundEntry(entry)
    }
}

impl From<&str> for BackendSource {
    fn from(s: &str) -> Self {
        BackendSource::ExtensionsDir(PathBuf::from(s))
    }
}

impl From<String> for BackendSource {
    fn from(s: String) -> Self {
        BackendSource::ExtensionsDir(PathBuf::from(s))
    }
}

impl From<PathBuf> for BackendSource {
    fn from(p: PathBuf) -> Self {
        BackendSource::ExtensionsDir(p)
    }
}

impl From<Arc<Registry>> for BackendSource {
    fn from(r: Arc<Registry>) -> Self {
        BackendSource::Registry(r)
    }
}

impl From<Arc<Executor>> for BackendSource {
    fn from(e: Arc<Executor>) -> Self {
        BackendSource::Executor(e)
    }
}

// ---- APCoreMCPError ---------------------------------------------------------

/// Errors that can occur during APCoreMCP construction or operation.
#[derive(Debug, thiserror::Error)]
pub enum APCoreMCPError {
    /// The server name must not be empty.
    #[error("name must not be empty")]
    EmptyName,

    /// The server name exceeds the maximum length of 255 characters.
    #[error("name exceeds maximum length of 255: {0}")]
    NameTooLong(usize),

    /// Tag values must not be empty strings.
    #[error("tag values must not be empty")]
    EmptyTag,

    /// The prefix must not be empty when provided.
    #[error("prefix must not be empty")]
    EmptyPrefix,

    /// The specified log level is not recognized.
    #[error("unknown log level: {0:?}. Valid: [\"CRITICAL\", \"DEBUG\", \"ERROR\", \"INFO\", \"WARNING\"]")]
    InvalidLogLevel(String),

    /// The explorer prefix must start with '/'.
    #[error("explorer_prefix must start with '/'")]
    InvalidExplorerPrefix,

    /// Failed to resolve the backend (registry/executor) from the source.
    #[error("backend resolution failed: {0}")]
    BackendResolution(String),

    /// Invalid configuration value (e.g. malformed Config Bus entry).
    #[error("config error: {0}")]
    Config(String),

    /// Unknown transport type.
    #[error("Unknown transport: {0:?}. Expected 'stdio', 'streamable-http', or 'sse'.")]
    UnknownTransport(String),

    /// A server runtime error.
    #[error("server error: {0}")]
    ServerError(String),

    /// OpenAI conversion error.
    #[cfg(feature = "mcp-openai")]
    #[error("openai conversion error: {0}")]
    ConverterError(#[from] crate::mcp::converters::openai::ConverterError),
}

// ---- APCoreMCPConfig --------------------------------------------------------

/// Configuration for the APCoreMCP bridge.
///
/// Matches the Python `APCoreMCP.__init__` parameters. Use [`Default::default()`]
/// for sensible defaults, then override fields as needed.
#[derive(Debug, Clone)]
pub struct APCoreMCPConfig {
    /// MCP server name (max 255 chars).
    pub name: String,
    /// MCP server version. `None` defaults to the crate version.
    pub version: Option<String>,
    /// Transport type: "stdio", "streamable-http", or "sse".
    pub transport: String,
    /// Host address for HTTP-based transports.
    pub host: String,
    /// Port number for HTTP-based transports.
    pub port: u16,
    /// Filter modules by tags. Only modules with ALL specified tags are exposed.
    pub tags: Option<Vec<String>>,
    /// Filter modules by ID prefix.
    pub prefix: Option<String>,
    /// Log level for the apcore_mcp logger (e.g. "DEBUG", "INFO").
    pub log_level: Option<String>,
    /// Validate tool inputs against schemas before execution.
    pub validate_inputs: bool,
    /// Redact sensitive (`x-sensitive`) fields from tool outputs before
    /// returning them to the client. Defaults to `true` (secure by default);
    /// the convenience [`ServeConfig`]/[`AsyncServeConfig`] expose this as a
    /// three-state `Option<bool>` where `None` keeps this default. [M-2]
    pub redact_output: bool,
    /// If true, unauthenticated requests receive 401.
    pub require_auth: bool,
    /// Marks a stdio deployment that receives requests from a remote gateway.
    pub remote_gateway: bool,
    /// Exact paths that bypass authentication.
    pub exempt_paths: Option<HashSet<String>>,
    /// Enable the browser-based Tool Explorer UI (HTTP only).
    pub explorer: bool,
    /// URL prefix for the explorer.
    pub explorer_prefix: String,
    /// Page title shown in the explorer browser tab and heading.
    pub explorer_title: String,
    /// Optional project name shown in the explorer footer.
    pub explorer_project_name: Option<String>,
    /// Optional project URL linked in the explorer footer.
    pub explorer_project_url: Option<String>,
    /// Allow tool execution from the explorer UI.
    pub allow_execute: bool,
    /// Optional built-in output format name ("json", "csv", "jsonl").
    /// When set, automatically uses the corresponding formatter from `apcore-toolkit`.
    pub output_format: crate::mcp::server::router::OutputFormat,
    /// Obsolete strategy preset input. Governed startup rejects a supplied value.
    pub strategy: Option<String>,
    /// Enable pipeline trace mode. When true, tool responses include
    /// pipeline trace data (strategy name, duration, steps).
    pub trace: bool,
    /// Enable the built-in observability middleware stack.
    ///
    /// When `true`, the builder constructs a shared apcore
    /// [`MetricsCollector`](crate::ops::MetricsCollector)
    /// plus [`UsageCollector`](apcore::UsageCollector)
    /// and installs the corresponding middleware on the executor. The
    /// metrics collector is also exposed at `/metrics` (Prometheus) and the
    /// usage collector at `/usage` (JSON summaries).
    pub observability: bool,
}

impl Default for APCoreMCPConfig {
    fn default() -> Self {
        Self {
            name: "apcore-mcp".to_string(),
            version: None,
            transport: "stdio".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8000,
            tags: None,
            prefix: None,
            log_level: None,
            validate_inputs: false,
            redact_output: true,
            require_auth: true,
            remote_gateway: false,
            exempt_paths: None,
            explorer: false,
            explorer_prefix: "/explorer".to_string(),
            explorer_title: "APCore MCP Explorer".to_string(),
            explorer_project_name: Some("apcore-mcp".to_string()),
            explorer_project_url: Some(
                "https://github.com/apstack/apcore-kit/tree/main/rust/src/mcp".to_string(),
            ),
            allow_execute: false,
            output_format: crate::mcp::server::router::OutputFormat::Json,
            strategy: None,
            trace: false,
            observability: false,
        }
    }
}

// ---- Valid log levels -------------------------------------------------------

const VALID_LOG_LEVELS: &[&str] = &["CRITICAL", "DEBUG", "ERROR", "INFO", "WARNING"];

// ---- Executor adapter -------------------------------------------------------

/// Adapts `apcore::Executor` to the [`crate::mcp::server::router::Executor`] trait
/// so that `ExecutionRouter` can dispatch MCP tool calls through it.
struct ApcoreExecutorAdapter {
    inner: Arc<Executor>,
    bound_entry: Option<Arc<apcore::entry::BoundEntry>>,
}

impl ApcoreExecutorAdapter {
    fn ensure_open(&self) -> Result<(), ExecutorError> {
        if self
            .bound_entry
            .as_ref()
            .is_some_and(|entry| entry.is_closed())
        {
            return Err(ExecutorError::Execution {
                code: "EXECUTION_CANCELLED".to_owned(),
                message: "The MCP entry is closed".to_owned(),
                details: None,
            });
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::mcp::server::router::Executor for ApcoreExecutorAdapter {
    fn discovery_executor(&self) -> Option<&Executor> {
        Some(&self.inner)
    }

    async fn call_async(
        &self,
        module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        version_hint: Option<&str>,
    ) -> Result<Value, ExecutorError> {
        self.ensure_open()?;
        self.inner
            .call(module_id, inputs.clone(), None, version_hint)
            .await
            .map_err(|e| ExecutorError::Execution {
                code: format!("{:?}", e.code),
                message: crate::mcp::server::approval_bridge::safe_execution_message(&e),
                details: None,
            })
    }

    fn stream_with_completion<'a>(
        &'a self,
        module_id: &str,
        inputs: &Value,
        context: &apcore::Context<Value>,
        version_hint: Option<&str>,
    ) -> Option<CompletedStream<'a>> {
        use tokio_stream::StreamExt;

        let module = self.inner.registry().get(module_id).ok()??;
        module.as_streaming()?;
        let (chunks, completion) = if let Some(entry) = &self.bound_entry {
            entry.stream_with_completion(module_id, inputs.clone(), Some(context), version_hint)
        } else {
            self.inner.stream_with_completion(
                module_id,
                inputs.clone(),
                Some(context),
                version_hint,
            )
        };
        let chunks = chunks.map(|item| {
            item.map_err(|error| ExecutorError::Execution {
                code: error.wire_code().into_owned(),
                message: crate::mcp::server::approval_bridge::safe_execution_message(&error),
                details: None,
            })
        });
        Some((Box::pin(chunks), completion))
    }

    async fn call_with_trace(
        &self,
        module_id: &str,
        inputs: &Value,
        _context: Option<&Value>,
        version_hint: Option<&str>,
    ) -> Option<Result<(Value, Value), ExecutorError>> {
        if let Err(error) = self.ensure_open() {
            return Some(Err(error));
        }
        let result = self
            .inner
            .call_with_trace(module_id, inputs.clone(), None, version_hint)
            .await;
        Some(match result {
            Ok((out, trace)) => {
                let trace_json = serde_json::to_value(&trace).unwrap_or(Value::Null);
                Ok((out, trace_json))
            }
            Err(e) => Err(ExecutorError::Execution {
                code: format!("{:?}", e.code),
                message: crate::mcp::server::approval_bridge::safe_execution_message(&e),
                details: None,
            }),
        })
    }

    /// Forward the caller's typed apcore `Context` into the executor.
    ///
    /// `call_async` and `call_with_trace` above pass `None` for the context,
    /// which makes apcore fabricate an anonymous `@external` one. Everything
    /// the router put in the real context was therefore discarded before the
    /// pipeline ran — including the elicit call id the approval gate needs to
    /// prompt a human, which is why interactive approval could never work on a
    /// CLI-launched server (host integration #29).
    ///
    /// Passing the context through is what preserves the shared `Context.data`
    /// map: apcore clones the context into the `PipelineContext` and on into
    /// the `ApprovalRequest`, and `Context`'s `Clone`/`child` both `Arc::clone`
    /// that map rather than copying it.
    async fn call_typed(
        &self,
        module_id: &str,
        inputs: &Value,
        context: &apcore::Context<Value>,
        version_hint: Option<&str>,
        want_trace: bool,
    ) -> Option<Result<(Value, Option<Value>), ExecutorError>> {
        if let Err(error) = self.ensure_open() {
            return Some(Err(error));
        }
        let to_executor_error = |error: apcore::errors::ModuleError| ExecutorError::Execution {
            code: error.wire_code().into_owned(),
            message: crate::mcp::server::approval_bridge::safe_execution_message(&error),
            details: None,
        };
        let captured = self
            .inner
            .governed_config()
            .map(|_| context.clone().with_audit_diagnostic_capture());
        let context = captured.as_ref().map_or(context, |(context, _)| context);
        let result = if want_trace {
            self.inner
                .call_with_trace(module_id, inputs.clone(), Some(context), version_hint)
                .await
                .map(|(out, trace)| {
                    (
                        out,
                        Some(serde_json::to_value(&trace).unwrap_or(Value::Null)),
                    )
                })
        } else {
            self.inner
                .call(module_id, inputs.clone(), Some(context), version_hint)
                .await
                .map(|out| (out, None))
        };
        if let Some(payload) = captured.and_then(|(_, audit)| audit.diagnostic()) {
            let code = result
                .as_ref()
                .err()
                .map(|error| error.wire_code().into_owned());
            crate::mcp::server::audit_response::publish(payload, code);
        }
        Some(result.map_err(to_executor_error))
    }

    /// Look up the descriptor-default `version_hint` for the spec's
    /// 3-source cascade. [A-D-006]
    fn version_hint_default(&self, module_id: &str) -> Option<String> {
        // apcore 0.22.0: get_definition() now returns
        // Result<Option<ModuleDescriptor>, ModuleError>; treat a lookup error
        // the same as "no descriptor" for this best-effort default resolution.
        self.inner
            .registry()
            .get_definition(module_id)
            .ok()
            .flatten()
            .and_then(|desc| desc.metadata.get("version_hint").cloned())
            .and_then(|v| v.as_str().map(|s| s.to_string()))
    }
}

// ---- APCoreMCP struct -------------------------------------------------------

/// The main MCP bridge. Wraps an apcore registry and executor, exposing
/// them as MCP tools over the configured transport.
/// Browser-independent guard tying the approval-store TTL sweep task to the
/// lifetime of the returned embeddable Router (and to the server future).
struct ApprovalSweepGuard {
    _task: std::sync::Mutex<Option<crate::mcp::stdio::BackgroundTask>>,
}

impl ApprovalSweepGuard {
    fn new(task: tokio::task::JoinHandle<()>) -> Self {
        Self {
            _task: std::sync::Mutex::new(Some(crate::mcp::stdio::BackgroundTask::new(task))),
        }
    }
}

pub struct APCoreMCP {
    config: APCoreMCPConfig,
    /// User-supplied registry for tool discovery. `None` when backend is
    /// an Executor (tool discovery goes through `executor.registry()`).
    standalone_registry: Option<Arc<Registry>>,
    executor: Arc<Executor>,
    bound_entry: Option<Arc<apcore::entry::BoundEntry>>,
    /// Optional authenticator for HTTP transport auth middleware.
    authenticator: Option<Arc<dyn Authenticator>>,
    metrics_collector: Option<Arc<dyn MetricsExporter>>,
    /// Auto-instantiated apcore metrics collector (when `observability=true`).
    #[cfg(feature = "mcp-host")]
    auto_metrics: Option<Arc<crate::ops::MetricsCollector>>,
    /// Auto-instantiated apcore usage collector (when `observability=true`).
    #[cfg(feature = "mcp-host")]
    auto_usage: Option<Arc<apcore::perception::UsageCollector>>,
    /// Reserved — accepted by builder but not yet passed to
    /// `ExecutionRouter::new_with_formatter` (requires converting to
    /// `Arc<dyn Fn>` or taking `&mut self`).
    #[allow(dead_code)]
    output_formatter: Option<OutputFormatter>,
    /// Retained Phase B approval store (when configured via
    /// [`approval_store`](APCoreMCPBuilder::approval_store)). Kept so the
    /// serve entry points can start its TTL sweep
    /// ([`ApprovalStore::start_sweep`]). [H-1]
    approval_store: Option<Arc<dyn crate::mcp::approval_store::ApprovalStore>>,
    artifact_store: Option<Arc<crate::mcp::MCPArtifactStore>>,
    multi_round: Option<crate::mcp::MultiRound>,
    /// Kit ACL retained for `validate_rules()` diagnostics after it has been
    /// wrapped in the official `ACLAuthorizer`.
    #[cfg(feature = "mcp-host")]
    acl: Option<Arc<crate::config::ACL>>,
}

/// Authenticate only for a live entry. Multi-tenant requests also need a
/// trusted partition, so they cannot fall back to the local default.
struct BoundAuthenticator {
    delegate: Arc<dyn Authenticator>,
    entry: Arc<apcore::entry::BoundEntry>,
}

#[async_trait::async_trait]
impl Authenticator for BoundAuthenticator {
    async fn authenticate(
        &self,
        headers: &std::collections::HashMap<String, String>,
    ) -> Option<apcore::Identity> {
        if self.entry.is_closed() {
            return None;
        }
        self.delegate
            .authenticate(headers)
            .await
            .filter(|identity| {
                !self.entry.is_closed()
                    && (!self.entry.scope().multi_tenant
                        || crate::internal::remote_entry::has_trusted_partition(identity))
            })
    }

    fn rejects_invalid_credentials(&self) -> bool {
        self.delegate.rejects_invalid_credentials()
    }
}

/// Project a tool list down to the entries shown in the Explorer UI,
/// dropping reserved `__apcore_*` meta-tools (F-043 AsyncTaskBridge). The
/// meta-tools remain in the MCP `tools/list` response — only the human-
/// facing UI hides them, since their multi-step submit/status/cancel/list
/// flow does not fit a one-form-per-tool layout.
///
/// Annotations are carried across so the UI can render its hint badges — the
/// destructive-tool warning in particular, on the surface that also offers
/// direct execution. The Python bridge hands the MCP tool objects to the
/// shared UI library verbatim and gets this for free; Rust has to project
/// them onto [`ToolInfo`] explicitly.
fn filter_explorer_tools(tools: &[Tool]) -> Vec<ToolInfo> {
    tools
        .iter()
        .filter(|t| {
            !t.name
                .starts_with(crate::mcp::server::async_task_bridge::META_TOOL_PREFIX)
        })
        .map(|t| ToolInfo {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.input_schema.clone(),
            annotations: t
                .annotations
                .as_ref()
                .and_then(|a| serde_json::to_value(a).ok()),
        })
        .collect()
}

impl APCoreMCP {
    /// Create a new builder.
    pub fn builder() -> APCoreMCPBuilder {
        APCoreMCPBuilder::default()
    }

    // -- Property accessors ---------------------------------------------------

    /// Internal helper — returns the registry for tool discovery.
    fn reg(&self) -> &Registry {
        match &self.standalone_registry {
            Some(reg) => reg,
            None => self.executor.registry(),
        }
    }

    /// Returns a reference to the underlying registry.
    pub fn registry(&self) -> &Registry {
        self.reg()
    }

    /// Returns a reference to the underlying executor.
    pub fn executor(&self) -> &Arc<Executor> {
        &self.executor
    }

    /// Create a RegistryListener if dynamic mode is enabled, leaving the
    /// caller responsible for invoking `listener.start(registry, factory)`
    /// once the `Arc<Registry>` and `Arc<MCPServerFactory>` are both
    /// available downstream of the build pipeline.
    ///
    /// `RegistryListener::start` now accepts `Arc<Registry>` (post-A-D-002),
    /// so wiring no longer requires `&mut Registry`; this function returns
    /// the unstarted listener so the build site can decide ordering.
    fn maybe_start_listener(dynamic: bool) -> Option<RegistryListener> {
        if dynamic {
            let listener = RegistryListener::new();
            log_info(format_args!(
                "Dynamic mode: RegistryListener created — caller must invoke \
                 listener.start(registry, factory) to begin processing events"
            ));
            Some(listener)
        } else {
            None
        }
    }

    /// Returns the currently registered tool names (module IDs), filtered
    /// by the configured tags and prefix.
    pub fn tools(&self) -> Vec<String> {
        let tags_refs: Option<Vec<&str>> = self
            .config
            .tags
            .as_ref()
            .map(|t| t.iter().map(|s| s.as_str()).collect());
        let tags_slice: Option<&[&str]> = tags_refs.as_deref();
        let prefix = self.config.prefix.as_deref();
        self.reg()
            .list(tags_slice, prefix, None)
            .into_iter()
            .filter(|id| crate::exact_probe::check_module(&self.executor, id, None).is_ok())
            .map(|s| s.to_string())
            .collect()
    }

    // -- build_server_components ----------------------------------------------

    /// Build the shared MCP server components used by `serve()` and `async_serve()`.
    ///
    /// Returns `(MCPServer, ExecutionRouter, Vec<Tool>, InitializationOptions, version)`.
    #[allow(clippy::type_complexity)]
    pub(crate) fn build_server_components(
        &self,
    ) -> Result<
        (
            MCPServer,
            Arc<ExecutionRouter>,
            Vec<Tool>,
            InitializationOptions,
            String,
            Option<Arc<crate::mcp::server::async_task_bridge::AsyncTaskBridge>>,
        ),
        APCoreMCPError,
    > {
        let version = self
            .config
            .version
            .clone()
            .unwrap_or_else(|| crate::mcp::VERSION.to_string());

        self.executor.enable_nested_calls();

        let factory = MCPServerFactory::new().with_artifact_store(self.artifact_store.clone());
        let mut server = factory
            .create_server(&self.config.name, &version)
            .map_err(|e| APCoreMCPError::ServerError(e.to_string()))?;

        // Build filtered tool definitions
        let tags_refs: Option<Vec<&str>> = self
            .config
            .tags
            .as_ref()
            .map(|t| t.iter().map(|s| s.as_str()).collect());
        let tags_slice: Option<&[&str]> = tags_refs.as_deref();
        let prefix = self.config.prefix.as_deref();
        let (tool_ids, tools): (Vec<_>, Vec<_>) = factory
            .build_tools_with_ids(self.reg(), tags_slice, prefix)
            .map_err(|e| APCoreMCPError::ServerError(e.to_string()))?
            .into_iter()
            .unzip();

        // Build output schema map for output redaction.
        let output_schema_map: std::collections::HashMap<String, Value> = {
            let module_ids = self.reg().list(tags_slice, prefix, None);
            let mut map = std::collections::HashMap::new();
            for module_id in module_ids {
                if let Ok(Some(descriptor)) = self.reg().get_definition(&module_id) {
                    if !descriptor.output_schema.is_null() {
                        map.insert(module_id.to_string(), descriptor.output_schema.clone());
                    }
                }
            }
            map
        };

        // [A-D-031] Async-hinted classification is now done dynamically by
        // the bridge at call time (`bridge.is_async_module_registered_self`),
        // so we no longer pre-populate a static `async_ids` set. The
        // pre-fix set was frozen at startup and stale on registry
        // mutations.
        use crate::mcp::server::async_task_bridge::AsyncTaskBridge;

        // Build an AsyncTaskBridge backed by the same executor.
        let bridge = match &self.bound_entry {
            Some(entry) => AsyncTaskBridge::for_bound_entry(Arc::clone(entry)),
            None => AsyncTaskBridge::new(Arc::clone(&self.executor)),
        };
        let bridge = Arc::new(bridge);

        // Append the four `__apcore_task_*` meta-tools to the tool list so
        // clients see them in `tools/list`.
        let mut tools = tools;
        MCPServerFactory::append_meta_tools(&mut tools);

        // [H-1] Phase B approvals: when an approval handler is configured,
        // instantiate the ApprovalBridge and advertise the
        // `__apcore_approval_check` meta-tool so MCP clients can poll the
        // status of pending approval requests.
        use crate::mcp::server::approval_bridge::ApprovalBridge;
        let approval_bridge = self.approval_store.as_ref().map(|store| {
            MCPServerFactory::append_approval_meta_tools(&mut tools);
            Arc::new(ApprovalBridge::from_store(Arc::clone(store)))
        });

        // Create execution router backed by the real apcore Executor, and
        // wire in the async bridge.
        let adapter = ApcoreExecutorAdapter {
            inner: Arc::clone(&self.executor),
            bound_entry: self.bound_entry.clone(),
        };
        let mut router_builder =
            ExecutionRouter::new(Box::new(adapter), self.config.validate_inputs, None)
                .with_redact_output(self.config.redact_output)
                .with_output_format(self.config.output_format)
                .with_trace(self.config.trace)
                .with_output_schemas(output_schema_map)
                .with_async_bridge(Arc::clone(&bridge));
        if let Some(ref approval_bridge) = approval_bridge {
            router_builder = router_builder.with_approval_bridge(Arc::clone(approval_bridge));
        }
        let router = Arc::new(router_builder);

        // Register handlers
        factory.register_handlers(&mut server, tools.clone(), Arc::clone(&router));

        factory.register_governed_tools(&mut server, Arc::clone(&router), &tools, tool_ids);

        // Register resource handlers. Reads dispatch through `router` so the
        // system.* resources added by #15(a) get the same ACL / approval /
        // redaction path a tools/call gets.
        factory.register_resource_handlers(&mut server, self.reg(), Arc::clone(&router));
        if let Some(config) = self.multi_round.clone() {
            server.set_multi_round(config);
        }

        // Which management surfaces (apstack/apcore-mcp#16) this
        // server instance actually exposes, for the `org.apstack/
        // management` initialize extension. Scanned with `visibility:
        // ["public", "hidden"]` — the same conservative choice
        // `Executor::governance_state` makes — so a control module
        // registered non-discoverable is still reported as present, since
        // it is still callable by id.
        let all_ids = self.reg().list(None, None, Some(&["public", "hidden"]));
        let management = crate::mcp::server::factory::ManagementCapabilities {
            health: all_ids.iter().any(|id| id.starts_with("system.health.")),
            usage: all_ids.iter().any(|id| id.starts_with("system.usage.")),
            manifest: all_ids.iter().any(|id| id.starts_with("system.manifest.")),
            control: all_ids.iter().any(|id| id.starts_with("system.control.")),
        };

        // Build init options
        let init_options =
            factory.build_init_options(&server, &self.config.name, &version, Some(management));

        // [apstack/apcore-mcp#15(b)] Warn — loudly, but do not refuse
        // to start — when system.control.* is registered and reachable with
        // no recognised gate protecting it. Executor assembly (ACL, approval
        // handler, strategy) is complete by this point and no transport has
        // started listening yet.
        self.warn_if_control_surface_unprotected();

        // FR-ACL-004 / PROTOCOL_SPEC §6.2.1 tier 2: rules that load cleanly
        // and can protect nothing. Same placement as the check above — the
        // ACL is fully assembled and no transport has started listening yet.
        #[cfg(feature = "mcp-host")]
        self.warn_acl_rules_that_protect_nothing();

        Ok((server, router, tools, init_options, version, Some(bridge)))
    }

    /// Log a loud, actionable warning for each `ACL::validate_rules()`
    /// finding — a `callers` / `targets` pattern array that closed §6.2.1's
    /// shape but still matches no legal module ID (e.g. `["$not", "*"]`),
    /// leaving the rule inert. Diagnostics only (PROTOCOL_SPEC §6.1.3): a
    /// finding never fails startup and never changes what the rule decides.
    ///
    /// Field names are `RuleValidationFinding`'s real ones —
    /// `rule_index` / `condition_path` / `condition_key` / `effect`. There is
    /// no free-text reason field; the message is built here, matching the
    /// Python and TypeScript bridges' wording exactly.
    #[cfg(feature = "mcp-host")]
    fn warn_acl_rules_that_protect_nothing(&self) {
        let Some(acl) = self.acl.as_deref() else {
            return;
        };
        Self::warn_ineffective_acl_rules(acl);
    }

    #[cfg(feature = "mcp-host")]
    fn warn_ineffective_acl_rules(acl: &crate::config::ACL) {
        for finding in acl.validate_rules() {
            let key_suffix = finding
                .condition_key
                .as_deref()
                .map(|k| format!(" ({k})"))
                .unwrap_or_default();
            log_warn(format_args!(
                "mcp.acl.rules[{}] '{}'{}: this pattern is well-formed but matches no legal \
                 module ID, so the '{}' rule protects nothing. It still loads and still changes \
                 no decision (PROTOCOL_SPEC §6.1.3) — rewrite the pattern or remove the rule.",
                finding.rule_index, finding.condition_path, key_suffix, finding.effect,
            ));
        }
    }

    /// Log a loud, actionable warning when `system.control.*` modules are
    /// registered but no recognised built-in gate protects them
    /// (apstack/apcore-mcp#15(b), apstack/apcore-mcp-rust#6).
    ///
    /// Reads `Executor::governance_state()` — a pure accessor added in
    /// apcore 0.28.0 (apcore#97) that reports what is actually wired into
    /// the running pipeline, not merely what fields are set. This is a
    /// warning only: it never refuses to start, since a deployment may be
    /// relying on a custom step or an upstream gateway this accessor cannot
    /// see (see `GovernanceState::unprotected_control_surface`'s own docs).
    fn warn_if_control_surface_unprotected(&self) {
        let governance = self.executor.governance_state();
        if !governance.unprotected_control_surface {
            return;
        }

        let mut missing = Vec::new();
        if !governance.acl_configured {
            missing.push("no ACL is configured (mcp.acl is empty or unset)".to_string());
        } else if !governance.builtin_acl_gate_wired {
            missing.push(
                "an ACL is configured, but the built-in ACL gate is not wired into the \
                 execution strategy"
                    .to_string(),
            );
        }
        if !governance.approval_handler_configured && !governance.policy_strict {
            missing.push(
                "no approval handler is configured and the execution policy is not strict"
                    .to_string(),
            );
        }
        if !governance.all_control_modules_require_approval {
            missing
                .push("not every system.control.* module declares requires_approval".to_string());
        }

        tracing::error!(
            "\n\
             ============================================================\n\
             UNPROTECTED MANAGEMENT SURFACE (apstack/apcore-mcp#15)\n\
             system.control.* modules are registered (update_config /\n\
             reload_module / toggle_feature), but no recognised gate is\n\
             wired to protect them:\n\
             {}\n\
             Any caller that can reach this server can reconfigure, reload,\n\
             or toggle apcore modules with NO authorization check.\n\
             \n\
             Fix at least one of:\n\
             - Configure `mcp.acl` with a rule gating `system.control.*`\n\
               (see `acl_builder`'s module doc for the reference template)\n\
               AND ensure the execution strategy wires the built-in ACL gate.\n\
             - Attach an ApprovalHandler, or set a strict ExecutionPolicy,\n\
               so every system.control.* call is put to a human.\n\
             ============================================================",
            missing
                .iter()
                .map(|reason| format!("  - {reason}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// Build an [`ExplorerConfig`] from the given tools and explorer parameters.
    ///
    /// Hides reserved `__apcore_*` meta-tools from the Explorer UI — they are
    /// protocol-level operations meant for programmatic MCP clients, not for
    /// the form-driven Explorer UX. They remain advertised via `tools/list`.
    /// Mirrors apcore-mcp-python's `__init__.py` which builds a parallel
    /// `explorer_tools` list excluding meta-tools.
    #[allow(clippy::too_many_arguments)]
    fn build_explorer_config(
        &self,
        tools: &[Tool],
        router: &Arc<ExecutionRouter>,
        prefix: &str,
        allow_execute: bool,
        title: &str,
        project_name: Option<&str>,
        project_url: Option<&str>,
    ) -> ExplorerConfig {
        let tool_infos = filter_explorer_tools(tools);

        let mut config = ExplorerConfig::new(tool_infos)
            .explorer_prefix(prefix)
            .allow_execute(allow_execute)
            .title(title);

        if let Some(name) = project_name {
            config = config.project_name(name);
        }
        if let Some(url) = project_url {
            config = config.project_url(url);
        }

        // Wire handle_call if allow_execute is enabled
        if allow_execute {
            let router_clone = Arc::clone(router);
            config.handle_call = Some(Arc::new(move |name, args| {
                let r = Arc::clone(&router_clone);
                Box::pin(async move {
                    let (content_items, is_error, error_type) =
                        r.handle_call(&name, &args, None).await;
                    // Convert ContentItem to Value for the explorer
                    let values: Vec<serde_json::Value> = content_items
                        .into_iter()
                        .map(|item| {
                            serde_json::json!({
                                "type": item.content_type,
                                "text": item.data
                            })
                        })
                        .collect();
                    (values, is_error, error_type)
                })
            }));
        }

        config
    }

    /// Synchronously start the MCP server (blocks the current thread).
    ///
    /// Creates a new Tokio runtime and runs the server transport loop.
    /// The transport is determined by `config.transport`:
    /// - `"stdio"` — standard I/O transport
    /// - `"streamable-http"` — HTTP-based streamable transport
    /// - `"sse"` — Server-Sent Events transport
    ///
    /// # Panics
    ///
    /// Panics if called from within an active Tokio runtime (e.g. inside
    /// `#[tokio::main]`).  Use [`serve_async`](Self::serve_async) for async
    /// contexts, or [`async_serve`](Self::async_serve) to obtain a router
    /// instead of running the transport.
    pub fn serve(&self) -> Result<(), APCoreMCPError> {
        self.serve_with_options(self.serve_options_from_config())
    }

    /// Build [`ServeOptions`] from the configuration the builder captured.
    ///
    /// The explorer setters on [`APCoreMCPBuilder`] (`include_explorer`,
    /// `path_prefix`, `explorer_title`, `explorer_project_name`,
    /// `explorer_project_url`, `allow_execute`) write to `self.config`, while
    /// `serve_with_options` reads explorer settings from its options argument.
    /// The no-options entry points bridge the two — passing
    /// `ServeOptions::default()` instead silently dropped every
    /// builder-configured explorer flag, including the CLI's `--explorer`,
    /// `--explorer-prefix`, `--explorer-title` and `--allow-execute`.
    fn serve_options_from_config(&self) -> ServeOptions {
        ServeOptions {
            explorer: ExplorerOptions {
                explorer: self.config.explorer,
                explorer_prefix: self.config.explorer_prefix.clone(),
                explorer_title: self.config.explorer_title.clone(),
                explorer_project_name: self.config.explorer_project_name.clone(),
                explorer_project_url: self.config.explorer_project_url.clone(),
                allow_execute: self.config.allow_execute,
            },
            ..Default::default()
        }
    }

    /// Synchronously start the MCP server with custom options (blocks the current thread).
    ///
    /// `opts.explorer` REPLACES the explorer configuration held on the builder;
    /// use [`serve`](Self::serve) to run with that configuration instead.
    ///
    /// # Panics
    ///
    /// Panics if called from within an active Tokio runtime; use
    /// [`serve_with_options_async`](Self::serve_with_options_async) there.
    pub fn serve_with_options(&self, opts: ServeOptions) -> Result<(), APCoreMCPError> {
        tokio::runtime::Runtime::new()
            .map_err(|e| APCoreMCPError::ServerError(e.to_string()))?
            .block_on(self.serve_with_options_async(opts))
    }

    /// Start the MCP server on the caller's Tokio runtime and run until shutdown.
    ///
    /// The async counterpart of [`serve`](Self::serve): it borrows the ambient
    /// runtime rather than constructing one, so it is safe to call from inside
    /// `#[tokio::main]` or any other async context. Like `serve`, it runs with
    /// the explorer configuration held on the builder.
    pub async fn serve_async(&self) -> Result<(), APCoreMCPError> {
        self.serve_with_options_async(self.serve_options_from_config())
            .await
    }

    /// Start the MCP server with custom options on the caller's Tokio runtime.
    pub async fn serve_with_options_async(&self, opts: ServeOptions) -> Result<(), APCoreMCPError> {
        crate::mcp::stdio::scope(
            self.config.transport.eq_ignore_ascii_case("stdio"),
            self.serve_with_options_inner(opts),
        )
        .await
        .map_err(|error| APCoreMCPError::ServerError(error.to_string()))?
    }

    async fn serve_with_options_inner(&self, opts: ServeOptions) -> Result<(), APCoreMCPError> {
        // Validate explorer prefix if explorer is enabled
        if opts.explorer.explorer && !opts.explorer.explorer_prefix.starts_with('/') {
            return Err(APCoreMCPError::InvalidExplorerPrefix);
        }

        let transport = self.config.transport.to_lowercase();
        if !["stdio", "streamable-http", "sse"].contains(&transport.as_str()) {
            return Err(APCoreMCPError::UnknownTransport(
                self.config.transport.clone(),
            ));
        }
        if self.approval_store.is_some() && transport == "sse" {
            return Err(APCoreMCPError::Config(
                "Phase B approval requires stdio or Streamable HTTP".to_string(),
            ));
        }
        let remote_entry = self
            .bound_entry
            .as_ref()
            .is_some_and(|entry| entry.scope().remote);
        if transport != "stdio" || self.config.remote_gateway || remote_entry {
            self.validate_network_governance()?;
            if transport == "stdio" {
                return Err(APCoreMCPError::Config(
                    "remote gateway stdio has no verified caller identity channel. Use an authenticated HTTP transport for remote BoundEntry backends.".into(),
                ));
            }
        }

        let (server, router, tools, init_options, version, async_bridge) =
            self.build_server_components()?;

        log_info(format_args!(
            "Starting MCP server '{}' v{} with {} tools via {}",
            self.config.name,
            version,
            tools.len(),
            transport,
        ));

        let mut transport_manager = self.transport_manager(tools.len());
        // Join SDK-owned disconnect/cancellation work before releasing stdout.
        // Vec<JoinHandle> deliberately detaches on a cancelled serving future;
        // each task then retains the stdout lease through its own cleanup.
        let cancellation_tasks = Arc::new(Mutex::new(Vec::new()));
        if let Some(ref bridge) = async_bridge {
            let bridge_weak = Arc::downgrade(bridge);
            let cancellation_tasks = cancellation_tasks.clone();
            let output_lease = crate::mcp::stdio::cleanup_lease();
            transport_manager.set_cancel_handler(Some(Arc::new(move |session_id: &str| {
                if let Some(b) = bridge_weak.upgrade() {
                    let session_id = session_id.to_string();
                    let output_lease = output_lease.clone();
                    let task = tokio::spawn(async move {
                        let _output_lease = output_lease;
                        let n = b.cancel_session_tasks(&session_id).await;
                        if n > 0 {
                            log_info(format_args!("Cancelled {n} async task(s) for session {session_id} on client disconnect"
                            ));
                        }
                    });
                    let mut tasks = cancellation_tasks.lock().unwrap_or_else(|poison| poison.into_inner());
                    tasks.retain(|task: &tokio::task::JoinHandle<()>| !task.is_finished());
                    tasks.push(task);
                }
            })));
        }
        let transport_manager = Arc::new(transport_manager);

        // Build the McpHandler from the server's registered handlers and
        // install the async-task cancel bridge so that MCP
        // `notifications/cancelled` triggers cooperative task cancellation.
        let mut server_handler = ServerHandler::from_server(&server, init_options)
            .ok_or_else(|| APCoreMCPError::ServerError("no tool handlers registered".into()))?;
        if let Some(ref bridge) = async_bridge {
            let bridge_weak = Arc::downgrade(bridge);
            let cancellation_tasks = cancellation_tasks.clone();
            let output_lease = crate::mcp::stdio::cleanup_lease();
            server_handler = server_handler.with_cancel_handler(Arc::new(move |key: &str| {
                if let Some(b) = bridge_weak.upgrade() {
                    // Cancel any task whose session_key matches, plus also
                    // try treating the key as a direct task_id.
                    let key = key.to_string();
                    let identity = crate::mcp::AUTH_IDENTITY
                        .try_with(Clone::clone)
                        .ok()
                        .flatten();
                    let output_lease = output_lease.clone();
                    let task = tokio::spawn(async move {
                        let _output_lease = output_lease;
                        b.cancel_for_request(&key, identity.as_ref()).await;
                    });
                    let mut tasks = cancellation_tasks
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    tasks.retain(|task: &tokio::task::JoinHandle<()>| !task.is_finished());
                    tasks.push(task);
                }
            }));
        }
        let handler: Arc<dyn crate::mcp::server::transport::McpHandler> = Arc::new(server_handler);

        // Build explorer router if enabled on HTTP transport.
        let explorer_router = if opts.explorer.explorer && transport != "stdio" {
            let explorer_config = self.build_explorer_config(
                &tools,
                &router,
                &opts.explorer.explorer_prefix,
                opts.explorer.allow_execute,
                &opts.explorer.explorer_title,
                opts.explorer.explorer_project_name.as_deref(),
                opts.explorer.explorer_project_url.as_deref(),
            );
            log_info(format_args!(
                "Explorer UI mounted at {}",
                opts.explorer.explorer_prefix
            ));
            Some(create_explorer_mount(explorer_config))
        } else {
            None
        };

        let _listener = Self::maybe_start_listener(opts.dynamic);

        if let Some(ref on_startup) = opts.on_startup {
            on_startup();
        }

        let mut approval_sweep = None;
        let result = async {
            // [H-1] Start the approval store TTL sweep, if configured.
            if let Some(ref store) = self.approval_store {
                if let Some(task) = store.start_sweep() {
                    approval_sweep = Some(crate::mcp::stdio::BackgroundTask::new(task));
                    log_info(format_args!("Approval store TTL sweep started"));
                }
            }
            match transport.as_str() {
                "streamable-http" => transport_manager
                    .run_streamable_http_with_auth(
                        Arc::clone(&handler),
                        &self.config.host,
                        self.config.port,
                        explorer_router,
                        self.network_auth_config(),
                    )
                    .await
                    .map_err(|e| APCoreMCPError::ServerError(e.to_string())),
                #[allow(deprecated)]
                "sse" => transport_manager
                    .run_sse_with_auth(
                        Arc::clone(&handler),
                        &self.config.host,
                        self.config.port,
                        explorer_router,
                        self.network_auth_config(),
                    )
                    .await
                    .map_err(|e| APCoreMCPError::ServerError(e.to_string())),
                _ => {
                    // stdio
                    transport_manager
                        .run_stdio(&*handler)
                        .await
                        .map_err(|e| APCoreMCPError::ServerError(e.to_string()))
                }
            }
        }
        .await;

        if let Some(sweep) = approval_sweep {
            sweep.stop().await;
        }
        let cleanup_tasks = std::mem::take(
            &mut *cancellation_tasks
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for task in cleanup_tasks {
            if let Err(error) = task.await {
                tracing::error!("async cancellation cleanup failed: {error}");
            }
        }
        let shutdown_result = if let Some(ref bridge) = async_bridge {
            bridge
                .shutdown()
                .await
                .map_err(|error| APCoreMCPError::ServerError(error.to_string()))
        } else {
            Ok(())
        };
        crate::mcp::stdio::drain_registered().await;

        if let Some(ref on_shutdown) = opts.on_shutdown {
            on_shutdown();
        }

        result.and(shutdown_result)
    }

    /// Asynchronously build the MCP server and return an axum [`Router`] for embedding.
    ///
    /// This is the async equivalent of [`serve`](Self::serve), but instead of
    /// blocking it returns the built router so callers can mount it in their own
    /// server infrastructure.
    pub async fn async_serve(&self, opts: AsyncServeOptions) -> Result<Router, APCoreMCPError> {
        // Validate explorer prefix
        if opts.explorer.explorer && !opts.explorer.explorer_prefix.starts_with('/') {
            return Err(APCoreMCPError::InvalidExplorerPrefix);
        }
        self.validate_network_governance()?;

        let (server, router, tools, init_options, version, async_bridge) =
            self.build_server_components()?;

        log_info(format_args!(
            "Building MCP app '{}' v{} with {} tools",
            self.config.name,
            version,
            tools.len(),
        ));

        let _listener = Self::maybe_start_listener(opts.dynamic);

        // [H-1] Start the approval store TTL sweep, if configured. The task
        // is owned by a guard attached to the returned Router so dropping the
        // Router aborts it instead of leaking a permanent background task.
        let approval_sweep = self.approval_store.as_ref().and_then(|store| {
            let task = store.start_sweep()?;
            log_info(format_args!("Approval store TTL sweep started"));
            Some(Arc::new(ApprovalSweepGuard::new(task)))
        });

        // Build the transport manager with optional auto-wired observability
        // exporters.
        let mut transport_manager = self.transport_manager(tools.len());
        if let Some(ref bridge) = async_bridge {
            let bridge_weak = Arc::downgrade(bridge);
            transport_manager.set_cancel_handler(Some(Arc::new(move |session_id: &str| {
                if let Some(b) = bridge_weak.upgrade() {
                    let session_id = session_id.to_string();
                    tokio::spawn(async move {
                        b.cancel_session_tasks(&session_id).await;
                    });
                }
            })));
        }
        let transport_manager = Arc::new(transport_manager);
        // router/bridge are kept alive via the ServerHandler built below
        // (the ExecutionRouter is captured by the server's call_tool handler).
        let _ = &router;

        // [H-3] Build the MCP handler from the server's registered handlers
        // and install the async-task cancel bridge, mirroring
        // `serve_with_options`. The handler is then mounted under `/mcp` so the
        // returned Router actually serves MCP traffic — not just /health,
        // /metrics, /usage.
        let mut server_handler = ServerHandler::from_server(&server, init_options)
            .ok_or_else(|| APCoreMCPError::ServerError("no tool handlers registered".into()))?;
        if let Some(ref bridge) = async_bridge {
            let bridge_weak = Arc::downgrade(bridge);
            server_handler = server_handler.with_cancel_handler(Arc::new(move |key: &str| {
                if let Some(b) = bridge_weak.upgrade() {
                    let key = key.to_string();
                    let identity = crate::mcp::AUTH_IDENTITY
                        .try_with(Clone::clone)
                        .ok()
                        .flatten();
                    tokio::spawn(async move {
                        b.cancel_for_request(&key, identity.as_ref()).await;
                    });
                }
            }));
        }
        let handler: Arc<dyn crate::mcp::server::transport::McpHandler> = Arc::new(server_handler);

        // Build the app router with `/health`, `/metrics`, `/usage`, and the
        // nested `/mcp` endpoint wired to the MCP handler.
        let mut app = transport_manager.build_streamable_http_app(Arc::clone(&handler), None);

        // Mount explorer if enabled
        if opts.explorer.explorer {
            let explorer_config = self.build_explorer_config(
                &tools,
                &router,
                &opts.explorer.explorer_prefix,
                opts.explorer.allow_execute,
                &opts.explorer.explorer_title,
                opts.explorer.explorer_project_name.as_deref(),
                opts.explorer.explorer_project_url.as_deref(),
            );
            let explorer_router = create_explorer_mount(explorer_config);
            app = app.merge(explorer_router);
            log_info(format_args!(
                "Explorer UI mounted at {}",
                opts.explorer.explorer_prefix
            ));
        }

        let router =
            crate::mcp::server::transport::apply_auth_layer(app, self.network_auth_config());
        Ok(match approval_sweep {
            Some(guard) => router.layer(axum::Extension(guard)),
            None => router,
        })
    }

    fn transport_manager(&self, module_count: usize) -> TransportManager {
        let metrics = self.metrics_collector.clone();
        #[cfg(feature = "mcp-host")]
        let metrics = metrics.or_else(|| {
            self.auto_metrics
                .clone()
                .map(|m| m as Arc<dyn MetricsExporter>)
        });
        let mut manager = TransportManager::new(metrics);
        manager.set_module_count(module_count);
        #[cfg(feature = "mcp-host")]
        if let Some(usage) = &self.auto_usage {
            manager.set_usage_exporter(Some(usage.clone()));
        }
        manager
    }

    fn network_auth_config(&self) -> crate::mcp::server::transport::HttpAuthConfig {
        let authenticator = self.authenticator.clone().map(|delegate| {
            if let Some(entry) = &self.bound_entry {
                Arc::new(BoundAuthenticator {
                    delegate,
                    entry: Arc::clone(entry),
                }) as Arc<dyn Authenticator>
            } else {
                delegate
            }
        });
        crate::mcp::server::transport::HttpAuthConfig {
            authenticator,
            require_auth: self.config.require_auth,
            explorer_prefix: None,
            exempt_paths: self.config.exempt_paths.clone(),
        }
    }

    fn validate_network_governance(&self) -> Result<(), APCoreMCPError> {
        if self.authenticator.is_none() || !self.config.require_auth {
            return Err(APCoreMCPError::Config(
                "network serving requires an Authenticator and mandatory caller authentication"
                    .into(),
            ));
        }
        if !self
            .bound_entry
            .as_ref()
            .is_some_and(|entry| crate::internal::remote_entry::supports_network_entry(entry))
        {
            return Err(APCoreMCPError::Config(
                "network serving requires a live Authorized or HostManaged remote BoundEntry with a governed Executor, a non-permissive Authorizer and a fail-closed AuditSink".into(),
            ));
        }
        if self.config.exempt_paths.as_ref().is_some_and(|paths| {
            paths
                .iter()
                .any(|path| !matches!(path.trim_start_matches('/'), "health" | "metrics"))
        }) {
            return Err(APCoreMCPError::Config(
                "network serving allows authentication exemptions only for /health and /metrics"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Convert the current registry contents into OpenAI-compatible tool definitions.
    ///
    /// Delegates to [`OpenAIConverter::convert_registry`], passing through the
    /// configured `tags` and `prefix` filters.
    ///
    /// # Arguments
    /// * `embed_annotations` - If true, append annotation hints to descriptions.
    /// * `strict` - If true, enable OpenAI strict mode on schemas.
    #[cfg(feature = "mcp-openai")]
    pub fn to_openai_tools(
        &self,
        embed_annotations: bool,
        strict: bool,
    ) -> Result<Vec<Value>, APCoreMCPError> {
        let converter = OpenAIConverter::new();

        // Build a JSON registry object from our Registry
        let registry_json = self.build_registry_json();

        let tags_refs: Option<Vec<&str>> = self
            .config
            .tags
            .as_ref()
            .map(|t| t.iter().map(|s| s.as_str()).collect());
        let tags_slice: Option<&[&str]> = tags_refs.as_deref();
        let prefix = self.config.prefix.as_deref();

        let tools = converter.convert_registry_json(
            &registry_json,
            embed_annotations,
            strict,
            tags_slice,
            prefix,
        )?;

        tracing::debug!("Converted {} tools to OpenAI format", tools.len());
        Ok(tools)
    }

    /// Build a JSON representation of the registry suitable for [`OpenAIConverter`].
    ///
    /// Returns a JSON object `{ "module_id": { "description": "...", "input_schema": {...}, "annotations": {...}, "tags": [...] }, ... }`.
    #[cfg(feature = "mcp-openai")]
    fn build_registry_json(&self) -> Value {
        let mut module_ids = self.reg().list(None, None, None);
        // Explicit sort required after apcore-toolkit 0.7.0 enabled
        // serde_json/preserve_order: Map now preserves insertion order
        // instead of alphabetical (BTreeMap) ordering.
        module_ids.sort();
        let mut map = serde_json::Map::new();

        for module_id in module_ids {
            if let Ok(Some(descriptor)) = self.reg().get_definition(&module_id) {
                // apcore 0.27: `describe()` is now fallible and returns a
                // markdown envelope (see `factory.rs`). `ModuleError` derives
                // `Serialize`, so leaving the call here would still have
                // compiled and silently written `{"Ok": "..."}` into the
                // converter's registry JSON. Read the descriptor's own
                // summary, which is what this map documented all along.
                let description = descriptor.description.clone();
                let annotations_json =
                    serde_json::to_value(&descriptor.annotations).unwrap_or(Value::Null);
                let tags_json: Vec<Value> = descriptor
                    .tags
                    .iter()
                    .map(|t| Value::String(t.clone()))
                    .collect();

                let entry = serde_json::json!({
                    "description": description,
                    "input_schema": descriptor.input_schema,
                    "output_schema": descriptor.output_schema,
                    "annotations": annotations_json,
                    "tags": tags_json,
                });
                map.insert(module_id.to_string(), entry);
            }
        }

        Value::Object(map)
    }
}

// ---- ExplorerOptions --------------------------------------------------------

/// Shared explorer configuration for [`ServeOptions`] and [`AsyncServeOptions`].
#[derive(Debug, Clone)]
pub struct ExplorerOptions {
    /// Enable the browser-based Tool Explorer UI.
    pub explorer: bool,
    /// URL prefix for the explorer.
    pub explorer_prefix: String,
    /// Page title shown in the explorer browser tab and heading.
    pub explorer_title: String,
    /// Optional project name shown in the explorer footer.
    pub explorer_project_name: Option<String>,
    /// Optional project URL linked in the explorer footer.
    pub explorer_project_url: Option<String>,
    /// Allow tool execution from the explorer UI.
    pub allow_execute: bool,
}

impl Default for ExplorerOptions {
    fn default() -> Self {
        Self {
            explorer: false,
            explorer_prefix: "/explorer".to_string(),
            explorer_title: "MCP Tool Explorer".to_string(),
            explorer_project_name: None,
            explorer_project_url: None,
            allow_execute: false,
        }
    }
}

// ---- ServeOptions -----------------------------------------------------------

/// Options for [`APCoreMCP::serve_with_options`].
#[derive(Default)]
pub struct ServeOptions {
    /// Callback invoked after setup, before the transport starts.
    pub on_startup: Option<Box<dyn Fn() + Send + Sync>>,
    /// Callback invoked after the transport completes (even on error).
    pub on_shutdown: Option<Box<dyn Fn() + Send + Sync>>,
    /// Explorer UI configuration.
    pub explorer: ExplorerOptions,
    /// Enable dynamic mode: start a RegistryListener that keeps the MCP
    /// tool list in sync with runtime registry changes.
    pub dynamic: bool,
}

impl std::fmt::Debug for ServeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServeOptions")
            .field("on_startup", &self.on_startup.as_ref().map(|_| "..."))
            .field("on_shutdown", &self.on_shutdown.as_ref().map(|_| "..."))
            .field("explorer", &self.explorer)
            .field("dynamic", &self.dynamic)
            .finish()
    }
}

// ---- AsyncServeOptions ------------------------------------------------------

/// Options for [`APCoreMCP::async_serve`].
#[derive(Debug, Default)]
pub struct AsyncServeOptions {
    /// Explorer UI configuration.
    pub explorer: ExplorerOptions,
    /// Enable dynamic mode: start a RegistryListener that keeps the MCP
    /// tool list in sync with runtime registry changes.
    pub dynamic: bool,
}

// ---- APCoreMCPBuilder -------------------------------------------------------

/// Convert an official Kit rule engine into the MCP builder's authorizer input.
#[cfg(feature = "mcp-host")]
pub trait IntoMcpAcl {
    fn into_acl(self) -> Arc<crate::config::ACL>;
}

#[cfg(feature = "mcp-host")]
impl IntoMcpAcl for crate::config::ACL {
    fn into_acl(self) -> Arc<crate::config::ACL> {
        Arc::new(self)
    }
}

#[cfg(feature = "mcp-host")]
impl IntoMcpAcl for Arc<crate::config::ACL> {
    fn into_acl(self) -> Arc<crate::config::ACL> {
        self
    }
}

/// Builder for [`APCoreMCP`].
#[derive(Default)]
pub struct APCoreMCPBuilder {
    pub config: APCoreMCPConfig,
    backend: Option<BackendSource>,
    governance: Option<apcore::GovernedConfig>,
    authenticator: Option<Arc<dyn Authenticator>>,
    metrics_collector: Option<Arc<dyn MetricsExporter>>,
    output_formatter: Option<OutputFormatter>,
    approval_handler: Option<Arc<dyn ApprovalHandler>>,
    approval_store: Option<Arc<dyn crate::mcp::approval_store::ApprovalStore>>,
    artifact_store: Option<Arc<crate::mcp::MCPArtifactStore>>,
    multi_round: Option<crate::mcp::MultiRound>,
    approval_notify_callback: Option<crate::mcp::adapters::approval::ApprovalNotifyCallback>,
    /// Post-settlement Step 11 `OutcomeObserver` instances to attach to the Executor.
    outcome_observers: Vec<Arc<dyn apcore::OutcomeObserver>>,
    /// Explicit ACL rule engine. Takes precedence over Config Bus `mcp.acl`.
    #[cfg(feature = "mcp-host")]
    acl: Option<Arc<crate::config::ACL>>,
}

impl APCoreMCPBuilder {
    /// Enable MCP 2026-07-28 multi round-trip preflight for tools and resources.
    pub fn multi_round(mut self, config: crate::mcp::MultiRound) -> Self {
        self.multi_round = Some(config);
        self
    }

    /// Enable authenticated resource links from this host-owned artifact store.
    pub fn artifact_store(mut self, store: Arc<crate::mcp::MCPArtifactStore>) -> Self {
        self.artifact_store = Some(store);
        self
    }

    /// Set the backend source (required).
    pub fn backend(mut self, source: impl Into<BackendSource>) -> Self {
        self.backend = Some(source.into());
        self
    }

    /// Assemble a registry backend with an explicit governed configuration.
    /// An injected executor retains its own governance configuration.
    pub fn governance(mut self, governance: apcore::GovernedConfig) -> Self {
        self.governance = Some(governance);
        self
    }

    /// Mark stdio as gateway-exposed so serving requires verified identity.
    pub fn remote_gateway(mut self, remote_gateway: bool) -> Self {
        self.config.remote_gateway = remote_gateway;
        self
    }

    /// Set the MCP server name.
    pub fn name(mut self, name: &str) -> Self {
        self.config.name = name.to_string();
        self
    }

    /// Set the MCP server version.
    pub fn version(mut self, version: &str) -> Self {
        self.config.version = Some(version.to_string());
        self
    }

    /// Set the tag filter.
    pub fn tags(mut self, tags: Vec<String>) -> Self {
        self.config.tags = Some(tags);
        self
    }

    /// Set the prefix filter.
    pub fn prefix(mut self, prefix: &str) -> Self {
        self.config.prefix = Some(prefix.to_string());
        self
    }

    /// Set the log level.
    pub fn log_level(mut self, level: &str) -> Self {
        self.config.log_level = Some(level.to_string());
        self
    }

    /// Set the transport type.
    pub fn transport(mut self, transport: &str) -> Self {
        self.config.transport = transport.to_string();
        self
    }

    /// Set the host address.
    pub fn host(mut self, host: &str) -> Self {
        self.config.host = host.to_string();
        self
    }

    /// Set the port number.
    pub fn port(mut self, port: u16) -> Self {
        self.config.port = port;
        self
    }

    /// Set whether to validate tool inputs.
    pub fn validate_inputs(mut self, validate: bool) -> Self {
        self.config.validate_inputs = validate;
        self
    }

    /// Set whether to redact sensitive fields from tool outputs.
    pub fn redact_output(mut self, redact: bool) -> Self {
        self.config.redact_output = redact;
        self
    }

    /// Set the built-in output format.
    ///
    /// Supports "json", "csv", and "jsonl". Automatically integrates
    /// with `apcore-toolkit`.
    pub fn output_format(mut self, format: crate::mcp::server::router::OutputFormat) -> Self {
        self.config.output_format = format;
        self
    }

    /// Set whether authentication is required.
    pub fn require_auth(mut self, require: bool) -> Self {
        self.config.require_auth = require;
        self
    }

    /// Set the authenticator for HTTP transport authentication.
    pub fn authenticator<A: Authenticator + 'static>(mut self, auth: A) -> Self {
        self.authenticator = Some(Arc::new(auth));
        self
    }

    /// Set the authenticator via an already-`Arc`-wrapped trait object.
    ///
    /// Use this when you hold an `Arc<dyn Authenticator>` (e.g. from
    /// [`ServeConfig::authenticator`]) rather than a concrete type.
    pub fn authenticator_arc(mut self, auth: Arc<dyn Authenticator>) -> Self {
        self.authenticator = Some(auth);
        self
    }

    /// Set the metrics collector.
    pub fn metrics_collector(mut self, collector: Arc<dyn MetricsExporter>) -> Self {
        self.metrics_collector = Some(collector);
        self
    }

    /// Set the output formatter.
    ///
    /// **Note:** Reserved — not yet wired into the execution router.
    pub fn output_formatter(mut self, formatter: OutputFormatter) -> Self {
        self.output_formatter = Some(formatter);
        self
    }

    /// Set the governed approval handler directly.
    ///
    /// When set, `build()` installs it on the Executor.
    /// Use [`approval_store`](Self::approval_store) to enable scoped MCP
    /// polling and resumption with an optional notification callback.
    pub fn approval_handler(mut self, handler: Arc<dyn ApprovalHandler>) -> Self {
        self.approval_handler = Some(handler);
        self
    }

    /// Configure Phase B async approvals backed by the given store.
    ///
    /// At `build()` time a [`GovernedStorageBackedApprovalHandler`] is installed on
    /// the executor and on the MCP status bridge. Supported on stdio and
    /// Streamable HTTP for direct tool calls. A supplied executor must be
    /// unshared and must not already have an approval handler. Combine with
    /// [`approval_notify`] to attach an out-of-band notification callback.
    ///
    /// [`GovernedStorageBackedApprovalHandler`]: crate::mcp::adapters::approval::GovernedStorageBackedApprovalHandler
    pub fn approval_store(
        mut self,
        store: Arc<dyn crate::mcp::approval_store::ApprovalStore>,
    ) -> Self {
        self.approval_store = Some(store);
        self
    }

    /// Attach a notification callback for Phase B approvals.
    ///
    /// The callback receives `(audit_id, module_id, arguments)` and can
    /// send an out-of-band notification (e.g. Slack, email). Only takes effect
    /// when [`approval_store`] is also set.
    ///
    /// [`approval_store`]: APCoreMCPBuilder::approval_store
    pub fn approval_notify<F>(mut self, callback: F) -> Self
    where
        F: Fn(String, String, serde_json::Value) + Send + Sync + 'static,
    {
        self.approval_notify_callback = Some(Arc::new(callback));
        self
    }

    /// Register a post-settlement Step 11 `OutcomeObserver` on the Executor.
    pub fn outcome_observer(mut self, observer: Arc<dyn apcore::OutcomeObserver>) -> Self {
        self.outcome_observers.push(observer);
        self
    }

    /// Configure ACL policy during `build()`, overriding Config Bus `mcp.acl`.
    ///
    /// The Kit ACL is wrapped in the official `ACLAuthorizer`, so it runs
    /// through Governed Assembly Mode rather than the retired `set_acl`
    /// compatibility bridge. Configure custom authorizers through
    /// `governance()`, and configure prebuilt Governed Executors before
    /// passing them in.
    #[cfg(feature = "mcp-host")]
    pub fn acl(mut self, acl: impl IntoMcpAcl) -> Self {
        self.acl = Some(acl.into_acl());
        self
    }

    /// Set exempt paths for authentication bypass.
    pub fn exempt_paths(mut self, paths: HashSet<String>) -> Self {
        self.config.exempt_paths = Some(paths);
        self
    }

    /// Enable the explorer UI.
    pub fn include_explorer(mut self, include: bool) -> Self {
        self.config.explorer = include;
        self
    }

    /// Set the explorer URL prefix.
    pub fn path_prefix(mut self, prefix: &str) -> Self {
        self.config.explorer_prefix = prefix.to_string();
        self
    }

    /// Set the explorer page title.
    pub fn explorer_title(mut self, title: &str) -> Self {
        self.config.explorer_title = title.to_string();
        self
    }

    /// Set the explorer project name.
    pub fn explorer_project_name(mut self, name: &str) -> Self {
        self.config.explorer_project_name = Some(name.to_string());
        self
    }

    /// Set the explorer project URL.
    pub fn explorer_project_url(mut self, url: &str) -> Self {
        self.config.explorer_project_url = Some(url.to_string());
        self
    }

    /// Set whether tool execution is allowed from the explorer UI.
    pub fn allow_execute(mut self, allow: bool) -> Self {
        self.config.allow_execute = allow;
        self
    }

    /// Record a strategy preset input so the builder can report a configuration error.
    pub fn strategy(mut self, name: &str) -> Self {
        self.config.strategy = Some(name.to_string());
        self
    }

    /// Enable or disable pipeline trace mode.
    ///
    /// When enabled, tool responses include pipeline trace data
    /// (strategy name, duration, steps) if the executor supports it.
    pub fn trace(mut self, enable: bool) -> Self {
        self.config.trace = enable;
        self
    }

    /// Enable or disable the built-in observability stack.
    ///
    /// When enabled, the builder auto-instantiates apcore's
    /// `MetricsCollector` + `UsageCollector` and installs the matching
    /// middleware on the executor. Metrics are exposed at `/metrics`
    /// (Prometheus text format) and usage summaries at `/usage` (JSON).
    ///
    /// Caller-supplied `metrics_collector` (via
    /// [`APCoreMCPBuilder::metrics_collector`]) takes precedence for the
    /// `/metrics` endpoint, preserving back-compat with custom trait
    /// object exporters.
    pub fn observability(mut self, enable: bool) -> Self {
        self.config.observability = enable;
        self
    }

    /// Async counterpart to [`build`](Self::build) — the only entry point
    /// that resolves `mcp.openapi.spec` from the Config Bus alone, with no
    /// backend given (PRD F-054 Acceptance Criterion 1).
    ///
    /// `build()` is deliberately synchronous — it matches every other
    /// language's constructor shape and every OTHER Config Bus section
    /// (`mcp.acl`, `mcp.middleware`) is pure, synchronous, in-memory parsing.
    /// `mcp.openapi` is not: resolving it means fetching and parsing a
    /// document, and `apcore-toolkit-rust`'s `load_spec` is built on async
    /// `reqwest`, with no synchronous fallback (unlike Python's `httpx.get`,
    /// which blocks synchronously by choice and is why Python's plain,
    /// synchronous `__init__` can do this same resolution inline). A caller
    /// with no explicit backend and no CLI flag, relying purely on
    /// `mcp.openapi.spec` in `apcore.yaml`, must call `build_async` — calling
    /// the plain `build()` in that situation still returns
    /// `APCoreMCPError::BackendResolution`, exactly as before this method
    /// existed.
    ///
    /// # Errors
    ///
    /// Returns every error [`build`](Self::build) can raise, plus
    /// [`APCoreMCPError::Config`] when `mcp.openapi.spec` cannot be fetched
    /// or parsed.
    pub async fn build_async(self) -> Result<APCoreMCP, APCoreMCPError> {
        #[cfg(feature = "mcp-host")]
        let mut builder = self;
        #[cfg(not(feature = "mcp-host"))]
        let builder = self;
        #[cfg(feature = "mcp-host")]
        if builder.backend.is_none() {
            if let Some(openapi_config) = crate::mcp::config::get_openapi_config() {
                let registry = crate::mcp::openapi_backend::build_openapi_backend_from_config(
                    &openapi_config,
                    Arc::new(Registry::new()),
                    false,
                )
                .await?;
                builder.backend = Some(BackendSource::Registry(registry));
            }
        }
        builder.build()
    }

    /// Consume the builder and produce an [`APCoreMCP`] instance.
    ///
    /// Validates all inputs matching Python validation order, then resolves
    /// the backend into a registry and executor.
    pub fn build(self) -> Result<APCoreMCP, APCoreMCPError> {
        self.build_with_pipeline_config(
            #[cfg(feature = "mcp-host")]
            None,
        )
    }

    fn build_with_pipeline_config(
        self,
        #[cfg(feature = "mcp-host")] host_config: Option<&crate::config::Config>,
    ) -> Result<APCoreMCP, APCoreMCPError> {
        // Validate name.
        //
        // The 255 bound counts CHARACTERS, not UTF-8 bytes: `str::len()` made a
        // 100-character CJK name measure 300 and fail here, while Python
        // (code points) and TypeScript (UTF-16 units) both accept it. Same
        // counting unit as `MCPServerFactory::create_server`. [A-D-FA-3]
        if self.config.name.is_empty() {
            return Err(APCoreMCPError::EmptyName);
        }
        let name_len = self.config.name.chars().count();
        if name_len > 255 {
            return Err(APCoreMCPError::NameTooLong(name_len));
        }

        // Validate tags
        if let Some(ref tags) = self.config.tags {
            for tag in tags {
                if tag.is_empty() {
                    return Err(APCoreMCPError::EmptyTag);
                }
            }
        }

        // Validate prefix
        if let Some(ref prefix) = self.config.prefix {
            if prefix.is_empty() {
                return Err(APCoreMCPError::EmptyPrefix);
            }
        }

        // Validate log level
        if let Some(ref level) = self.config.log_level {
            let upper = level.to_uppercase();
            if !VALID_LOG_LEVELS.contains(&upper.as_str()) {
                return Err(APCoreMCPError::InvalidLogLevel(level.clone()));
            }
        }

        // Register MCP config namespace and error formatter (idempotent)
        #[cfg(feature = "mcp-host")]
        crate::mcp::config::register_mcp_namespace();
        crate::mcp::adapters::errors::register_mcp_formatter();

        let backend = self.backend.ok_or_else(|| {
            APCoreMCPError::BackendResolution("backend source is required".to_string())
        })?;
        #[allow(unused_variables)]
        let (governed, prebuilt) = match &backend {
            BackendSource::Executor(executor) => (executor.governed_config().is_some(), true),
            BackendSource::BoundEntry(_) => (true, true),
            _ => (true, false),
        };
        let has_authorizer = self
            .governance
            .as_ref()
            .is_some_and(|config| config.authorizer.is_some());
        #[cfg(feature = "mcp-host")]
        let caller_acl_supplied = self.acl.is_some();
        #[cfg(not(feature = "mcp-host"))]
        let caller_acl_supplied = false;
        if caller_acl_supplied && prebuilt {
            return Err(APCoreMCPError::Config(
                "Configure the Authorizer on the prebuilt Executor before passing it to APCoreMCPBuilder::backend()".into(),
            ));
        }
        if caller_acl_supplied && has_authorizer {
            return Err(APCoreMCPError::Config(
                "Specify either APCoreMCPBuilder::acl() or GovernedConfig.authorizer".into(),
            ));
        }
        #[cfg(feature = "mcp-host")]
        let mut effective_acl = self.acl;
        #[cfg(feature = "mcp-host")]
        let retained_acl = effective_acl.clone();

        #[cfg(feature = "mcp-host")]
        let discovered_host_config = if host_config.is_none() {
            Some(
                crate::config::Config::discover()
                    .map_err(|error| APCoreMCPError::Config(error.to_string()))?,
            )
        } else {
            None
        };
        #[cfg(feature = "mcp-host")]
        let effective_config = host_config.or(discovered_host_config.as_ref());
        #[cfg(feature = "mcp-host")]
        let executor_settings = {
            let config = effective_config.expect("host config resolved above");
            crate::config::reject_retired_config_keys(config).map_err(|error| {
                APCoreMCPError::Config(format!("CONFIG_INVALID: {}", error.message))
            })?;
            let settings = if matches!(&backend, BackendSource::Registry(_)) {
                crate::config::compile_executor_settings(config)
                    .map_err(|error| APCoreMCPError::Config(error.to_string()))?
            } else {
                ExecutorSettings::default()
            };
            let use_executor_authorizer = governed && (prebuilt || has_authorizer);
            if effective_acl.is_none() && !use_executor_authorizer {
                effective_acl =
                    crate::mcp::acl_builder::build_acl_from_config(config.get("mcp.acl"))?
                        .map(Arc::new);
            }
            settings
        };
        #[cfg(not(feature = "mcp-host"))]
        let executor_settings = ExecutorSettings::default();

        let (standalone_registry, mut executor, mut bound_entry) = match backend {
            BackendSource::ExtensionsDir(path) => {
                return Err(APCoreMCPError::BackendResolution(format!(
                    "Rust directory discovery is unsupported for '{}'. \
                     Pass a compiled registry or executor with a ModulePack, \
                     or use --from-openapi for the standalone server.",
                    path.display()
                )));
            }
            BackendSource::Registry(reg) => {
                // Tool discovery and execution share the registry instance.
                let had_governance = self.governance.is_some();
                let mut governance = self.governance.unwrap_or_default();
                #[cfg(feature = "mcp-host")]
                if let Some(acl) = effective_acl.take() {
                    APCoreMCP::warn_ineffective_acl_rules(&acl);
                    governance.authorizer =
                        Some(Arc::new(crate::config::ACLAuthorizer::new((*acl).clone())));
                }
                if governance.authorizer.is_none() {
                    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
                }
                if governance.audit_sink.is_none() {
                    // No implicit in-memory ring sink: a sink-less deployment
                    // has audit disabled (matching Python/TypeScript) and is
                    // rejected by remote network governance until the host
                    // supplies a durable sink.
                    governance.audit_disabled = true;
                    if !had_governance {
                        governance.local_zero_config = true;
                    }
                }
                let executor = Arc::new(Executor::in_memory_governed_with_settings(
                    Arc::clone(&reg),
                    governance,
                    executor_settings,
                ));
                (Some(reg), executor, None)
            }
            BackendSource::Executor(exec) => (None, exec, None),
            BackendSource::BoundEntry(entry) => (None, Arc::clone(entry.executor()), Some(entry)),
        };

        let retained_store = self.approval_store;
        if bound_entry.is_some() && self.approval_handler.is_some() {
            return Err(APCoreMCPError::Config(
                "Configure approval on the supplied BoundEntry".to_owned(),
            ));
        }
        if bound_entry.is_none() && (retained_store.is_some() || self.approval_handler.is_some()) {
            use crate::mcp::adapters::approval::GovernedStorageBackedApprovalHandler;
            let owned_executor = Arc::try_unwrap(executor).map_err(|_| {
                APCoreMCPError::Config(
                    "Approval configuration requires an unshared Executor".to_string(),
                )
            })?;
            let mut governance = owned_executor
                .governed_config()
                .expect("Executor is always governed")
                .clone();
            // A host-supplied approval handler (builder or prebuilt Executor)
            // takes precedence over a Kit approval store; the store remains
            // available for MCP status polling but is not installed as a
            // second handler.
            let host_handler = self
                .approval_handler
                .or_else(|| governance.approval_handler.take());
            governance.approval_handler = if let Some(handler) = host_handler {
                Some(handler)
            } else if let Some(store) = &retained_store {
                if !store.supports_scoped_approval() || !store.supports_governed_approval() {
                    return Err(APCoreMCPError::Config(
                        "Phase B approval requires a scoped approval store with governed support"
                            .into(),
                    ));
                }
                let mut handler = GovernedStorageBackedApprovalHandler::new(Arc::clone(store))
                    .for_tool_responses();
                if let Some(cb) = self.approval_notify_callback {
                    handler = handler.with_notify(move |id, module, args| cb(id, module, args));
                }
                let handler = Arc::new(handler);
                if governance.approval_audit_coordinator.is_none() {
                    governance.approval_audit_coordinator = Some(handler.clone());
                }
                Some(handler)
            } else {
                None
            };
            // A host-supplied handler wins the approval decision, but a
            // retained governed store still owns the pending-audit gate that
            // must confirm the ACK before a pending approval may be redeemed.
            if governance.approval_audit_coordinator.is_none() {
                if let Some(store) = &retained_store {
                    if store.supports_scoped_approval() && store.supports_governed_approval() {
                        governance.approval_audit_coordinator = Some(Arc::new(
                            GovernedStorageBackedApprovalHandler::new(Arc::clone(store)),
                        ));
                    }
                }
            }
            executor = Arc::new(owned_executor.with_governed(governance));
        }

        if let Some(registry) = standalone_registry.as_ref().filter(|_| {
            self.config.require_auth
                && self.authenticator.is_some()
                && executor.remote_governance_ready()
        }) {
            let owned_executor = Arc::try_unwrap(executor).map_err(|_| {
                APCoreMCPError::Config("Remote binding requires an unshared Executor".to_owned())
            })?;
            let entry = crate::internal::remote_entry::bind_authorized_executor(
                owned_executor,
                Arc::clone(registry),
                "mcp",
            )
            .map_err(|error| APCoreMCPError::Config(error.message))?;
            executor = Arc::clone(entry.executor());
            bound_entry = Some(entry);
        }

        // ── Validate retired `mcp.middleware` & attach OutcomeObservers ──
        #[cfg(feature = "mcp-host")]
        {
            let config_value =
                effective_config.and_then(|config| config.get_declared("mcp.middleware"));
            crate::mcp::middleware_builder::build_middleware_from_config(config_value)?;
        }
        for obs in self.outcome_observers {
            executor.add_outcome_observer(obs);
        }

        // ── Auto-wire observability observers ─────────────────────────
        //
        // When `observability=true`, auto-instantiate the apcore
        // MetricsCollector + UsageCollector and attach Step 11 OutcomeObservers
        // on the executor. The collectors are retained for `/metrics` and `/usage`.
        #[cfg(not(feature = "mcp-host"))]
        if self.config.observability {
            return Err(APCoreMCPError::Config(
                "automatic observability requires the mcp-host feature".into(),
            ));
        }
        #[cfg(feature = "mcp-host")]
        let (auto_metrics, auto_usage) = if self.config.observability {
            use apcore::perception::UsageObserver;

            use crate::ops::{MetricsCollector, MetricsObserver};

            let metrics = Arc::new(MetricsCollector::new());
            let usage = Arc::new(apcore::perception::UsageCollector::new(60_000, None));

            executor.add_outcome_observer(Arc::new(MetricsObserver::new(Arc::clone(&metrics))));
            executor.add_outcome_observer(Arc::new(UsageObserver::new(Arc::clone(&usage))));
            log_info(format_args!(
                "Observability observers auto-wired (MetricsObserver + UsageObserver)"
            ));
            (Some(metrics), Some(usage))
        } else {
            (None, None)
        };

        if self.config.strategy.is_some() {
            return Err(APCoreMCPError::Config(
                "Governed execution does not accept a strategy preset".into(),
            ));
        }

        Ok(APCoreMCP {
            config: self.config,
            standalone_registry,
            executor,
            bound_entry,
            authenticator: self.authenticator,
            metrics_collector: self.metrics_collector,
            #[cfg(feature = "mcp-host")]
            auto_metrics,
            #[cfg(feature = "mcp-host")]
            auto_usage,
            output_formatter: self.output_formatter,
            approval_store: retained_store,
            artifact_store: self.artifact_store,
            multi_round: self.multi_round,
            #[cfg(feature = "mcp-host")]
            acl: retained_acl,
        })
    }
}

// ---- Top-level convenience functions ----------------------------------------

/// Configuration for the convenience [`serve`] function.
///
/// Extended to cover the key fields from Python's `serve()` signature.
/// Fields with no direct Rust type use `Option<serde_json::Value>` as
/// a placeholder with a TODO comment. [D1-001]
#[derive(Clone)]
pub struct ServeConfig {
    /// MCP server name.
    pub name: String,
    /// MCP server version. `None` defaults to the crate version.
    pub version: Option<String>,
    /// Transport type: "stdio", "streamable-http", or "sse".
    pub transport: String,
    /// Whether this stdio deployment is exposed through a remote gateway.
    pub remote_gateway: bool,
    /// Governed configuration for a registry backend.
    pub governance: Option<apcore::GovernedConfig>,
    /// Host address for HTTP-based transports.
    pub host: String,
    /// Port number for HTTP-based transports.
    pub port: u16,
    /// Filter modules by tags.
    pub tags: Option<Vec<String>>,
    /// Filter modules by ID prefix.
    pub prefix: Option<String>,
    /// Log level for the apcore_mcp logger.
    pub log_level: Option<String>,
    /// Validate tool inputs against schemas before execution.
    pub validate_inputs: bool,
    /// Pipeline execution strategy preset.
    pub strategy: Option<String>,
    // ---- Fields added for Python parity [D1-001] ----------------------------
    /// JWT authenticator for HTTP transports.
    pub authenticator: Option<std::sync::Arc<dyn crate::mcp::auth::protocol::Authenticator>>,
    /// Whether authentication is required (forwarded to authenticator/middleware).
    pub require_auth: Option<bool>,
    /// HTTP paths that bypass authentication.
    pub exempt_paths: Option<Vec<String>>,
    /// Whether to redact sensitive (`x-sensitive`) fields from tool output.
    ///
    /// Three-state semantics — `None` is **not** "redaction off": [M-2]
    /// - `None` (default): defer to the builder default, which is `true`
    ///   (redaction **enabled**). The convenience function only calls
    ///   `builder.redact_output(..)` when this is `Some`, so leaving it `None`
    ///   keeps the secure-by-default behaviour.
    /// - `Some(true)`: explicitly enable redaction.
    /// - `Some(false)`: explicitly **disable** redaction (sensitive fields are
    ///   returned to the client verbatim).
    pub redact_output: Option<bool>,
    /// Built-in output format.
    pub output_format: Option<crate::mcp::server::router::OutputFormat>,
    /// Observability configuration.
    pub observability: Option<serde_json::Value>,
    // ---- [M-1] Config-surface alignment with the builder -------------------
    /// Enable pipeline trace mode (responses include strategy/duration/steps).
    pub trace: Option<bool>,
    /// Optional custom output formatter closure (shareable variant).
    pub output_formatter: Option<crate::mcp::server::router::SharedOutputFormatter>,
    /// Enable the browser-based Tool Explorer UI (HTTP transports).
    pub explorer: Option<bool>,
    /// URL prefix for the explorer.
    pub explorer_prefix: Option<String>,
    /// Page title shown in the explorer browser tab and heading (branding).
    pub explorer_title: Option<String>,
    /// Optional project name shown in the explorer footer (branding).
    pub explorer_project_name: Option<String>,
    /// Optional project URL linked in the explorer footer (branding).
    pub explorer_project_url: Option<String>,
    /// Allow tool execution from the explorer UI.
    pub allow_execute: Option<bool>,
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            name: "apcore-mcp".to_string(),
            version: None,
            transport: "stdio".to_string(),
            remote_gateway: false,
            governance: None,
            host: "127.0.0.1".to_string(),
            port: 8000,
            tags: None,
            prefix: None,
            log_level: None,
            validate_inputs: false,
            strategy: None,
            authenticator: None,
            require_auth: None,
            exempt_paths: None,
            redact_output: None,
            output_format: None,
            observability: None,
            trace: None,
            output_formatter: None,
            explorer: None,
            explorer_prefix: None,
            explorer_title: None,
            explorer_project_name: None,
            explorer_project_url: None,
            allow_execute: None,
        }
    }
}

/// Configuration for the convenience [`async_serve`] function.
///
/// Extended to mirror Python's `async_serve()` signature (~25 fields). [D1-002]
#[derive(Clone)]
pub struct AsyncServeConfig {
    /// Governed configuration for a registry backend.
    pub governance: Option<apcore::GovernedConfig>,
    /// MCP server name.
    pub name: String,
    /// MCP server version. `None` defaults to the crate version.
    pub version: Option<String>,
    /// Filter modules by tags.
    pub tags: Option<Vec<String>>,
    /// Filter modules by ID prefix.
    pub prefix: Option<String>,
    /// Log level for the apcore_mcp logger.
    pub log_level: Option<String>,
    /// Validate tool inputs against schemas before execution.
    pub validate_inputs: bool,
    /// Pipeline execution strategy preset.
    pub strategy: Option<String>,
    // ---- Fields added for Python parity [D1-002] ----------------------------
    /// JWT authenticator for HTTP transports.
    pub authenticator: Option<std::sync::Arc<dyn crate::mcp::auth::protocol::Authenticator>>,
    /// Whether authentication is required.
    pub require_auth: Option<bool>,
    /// HTTP paths that bypass authentication.
    pub exempt_paths: Option<Vec<String>>,
    /// Whether to redact sensitive (`x-sensitive`) fields from tool output.
    ///
    /// Three-state semantics — `None` is **not** "redaction off": [M-2]
    /// - `None` (default): defer to the builder default, which is `true`
    ///   (redaction **enabled**). The convenience function only calls
    ///   `builder.redact_output(..)` when this is `Some`, so leaving it `None`
    ///   keeps the secure-by-default behaviour.
    /// - `Some(true)`: explicitly enable redaction.
    /// - `Some(false)`: explicitly **disable** redaction (sensitive fields are
    ///   returned to the client verbatim).
    pub redact_output: Option<bool>,
    /// Built-in output format.
    pub output_format: Option<crate::mcp::server::router::OutputFormat>,
    /// Observability configuration.
    pub observability: Option<serde_json::Value>,
    // ---- [M-1] Config-surface alignment with the builder -------------------
    /// Enable pipeline trace mode (responses include strategy/duration/steps).
    pub trace: Option<bool>,
    /// Optional custom output formatter closure (shareable variant).
    pub output_formatter: Option<crate::mcp::server::router::SharedOutputFormatter>,
    /// Enable the browser-based Tool Explorer UI.
    pub explorer: Option<bool>,
    /// URL prefix for the explorer.
    pub explorer_prefix: Option<String>,
    /// Page title shown in the explorer browser tab and heading (branding).
    pub explorer_title: Option<String>,
    /// Optional project name shown in the explorer footer (branding).
    pub explorer_project_name: Option<String>,
    /// Optional project URL linked in the explorer footer (branding).
    pub explorer_project_url: Option<String>,
    /// Allow tool execution from the explorer UI.
    pub allow_execute: Option<bool>,
}

impl Default for AsyncServeConfig {
    fn default() -> Self {
        Self {
            governance: None,
            name: "apcore-mcp".to_string(),
            version: None,
            tags: None,
            prefix: None,
            log_level: None,
            validate_inputs: false,
            strategy: None,
            authenticator: None,
            require_auth: None,
            exempt_paths: None,
            redact_output: None,
            output_format: None,
            observability: None,
            trace: None,
            output_formatter: None,
            explorer: None,
            explorer_prefix: None,
            explorer_title: None,
            explorer_project_name: None,
            explorer_project_url: None,
            allow_execute: None,
        }
    }
}

/// Configuration for the convenience [`to_openai_tools`] function.
#[derive(Debug, Clone)]
#[cfg(feature = "mcp-openai")]
pub struct OpenAIToolsConfig {
    /// Embed annotation metadata in tool descriptions.
    pub embed_annotations: bool,
    /// Add `strict: true` for OpenAI Structured Outputs.
    pub strict: bool,
    /// Filter modules by tags.
    pub tags: Option<Vec<String>>,
    /// Filter modules by ID prefix.
    pub prefix: Option<String>,
}

#[cfg(feature = "mcp-openai")]
impl Default for OpenAIToolsConfig {
    fn default() -> Self {
        Self {
            embed_annotations: false,
            strict: true,
            tags: None,
            prefix: None,
        }
    }
}

/// Optional host configuration values consumed by the convenience [`crate::mcp::serve`] /
/// [`crate::mcp::async_serve`] functions. Mirrors the 9 scalar keys declared in
/// `mcp_defaults` and the corresponding TypeScript `ConfigBusDefaults` so
/// callers setting `APCORE_MCP_PORT=9000` actually see the change. [D9-003]
#[derive(Debug, Default, Clone)]
pub struct McpScalarConfig {
    pub transport: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub name: Option<String>,
    pub log_level: Option<String>,
    pub validate_inputs: Option<bool>,
    pub explorer: Option<bool>,
    pub explorer_prefix: Option<String>,
    pub require_auth: Option<bool>,
}

/// Returns the default configuration values for the MCP namespace.
///
/// Mirrors `apcore_mcp.MCP_DEFAULTS` in the Python SDK and
/// `MCP_DEFAULTS` in the TypeScript SDK so all three language
/// bindings expose the same top-level defaults surface.
pub fn mcp_defaults() -> serde_json::Value {
    serde_json::json!({
        "transport": "stdio",
        "host": "127.0.0.1",
        "port": 8000,
        "name": "apcore-mcp",
        "log_level": null,
        "validate_inputs": false,
        "explorer": false,
        "explorer_prefix": "/explorer",
        "require_auth": true,
        // [A-013] No `output_format` key. Python's MCP_DEFAULTS (config.py:14)
        // and TypeScript's (config.ts:12) do not publish one, so honouring
        // `mcp.output_format` / `APCORE_MCP_OUTPUT_FORMAT` here made the same
        // Config Bus file produce CSV from the Rust bridge and JSON from the
        // other two. The option remains available programmatically
        // (`APCoreMCPBuilder::output_format`, `ServeConfig::output_format`) and
        // via the CLI's `--output-format`, as it is in all three SDKs.
        // Declarative middleware list. Each entry is { type: string, ...kwargs }.
        // See `middleware_builder::build_middleware_from_config` for supported types.
        "middleware": [],
        // Declarative ACL — { default_effect: "deny"|"allow", rules: [ACLRule...] }.
        // `null` or missing means "no ACL" (allow all). See `acl_builder::build_acl_from_config`.
        "acl": null,
        // OpenAPI backend — { spec, base_url, prefix, include, exclude,
        // include_deprecated, timeout, headers, acknowledge_unapproved_writes }.
        // `spec` is the FIRST path-typed key in this namespace and is
        // explicitly NOT covered by apcore 0.30.0's `Config::path_typed_keys()`
        // — see `openapi_backend::resolve_spec_location`, which owns its own
        // empty/URL/relative-path rules instead.
        "openapi": null
    })
}

fn read_scalar_config() -> McpScalarConfig {
    #[cfg(feature = "mcp-host")]
    return super::config::get_scalar_config();
    #[cfg(not(feature = "mcp-host"))]
    McpScalarConfig::default()
}

/// Convenience: build and serve in one call (blocking).
///
/// Constructs an [`APCoreMCP`] internally from the given backend source
/// and config, then calls [`APCoreMCP::serve`].
pub fn serve(backend: impl Into<BackendSource>, config: ServeConfig) -> Result<(), APCoreMCPError> {
    // [D9-003] Apply caller-wins precedence: caller `ServeConfig` field →
    // Config Bus → hardcoded `ServeConfig::default()`. We can only detect
    // "caller did not set this field" by comparing to the default value.
    // Callers who pass `ServeConfig { name: "x".into(), ..ServeConfig::default() }`
    // and set `APCORE_MCP_PORT=9000` in env will see port resolve to 9000.
    let defaults = ServeConfig::default();
    // The default transport can be overridden by discovery itself. Protect
    // discovery conservatively until that decision is known; explicit HTTP/SSE
    // callers never redirect stdout during discovery.
    let bus = crate::mcp::stdio::scope_sync(
        config.transport.eq_ignore_ascii_case("stdio"),
        read_scalar_config,
    )
    .map_err(|error| APCoreMCPError::ServerError(error.to_string()))?;
    let transport = if config.transport != defaults.transport {
        config.transport.clone()
    } else {
        bus.transport.unwrap_or(config.transport.clone())
    };
    crate::mcp::stdio::scope_sync(transport.eq_ignore_ascii_case("stdio"), || {
        let host = if config.host != defaults.host {
            config.host.clone()
        } else {
            bus.host.unwrap_or(config.host.clone())
        };
        let port = if config.port != defaults.port {
            config.port
        } else {
            bus.port.unwrap_or(config.port)
        };
        let name = if config.name != defaults.name {
            config.name.clone()
        } else {
            bus.name.unwrap_or(config.name.clone())
        };
        let validate_inputs = if config.validate_inputs != defaults.validate_inputs {
            config.validate_inputs
        } else {
            bus.validate_inputs.unwrap_or(config.validate_inputs)
        };
        let log_level = config.log_level.clone().or(bus.log_level);

        let mut builder = APCoreMCP::builder()
            .backend(backend)
            .name(&name)
            .transport(&transport)
            .host(&host)
            .port(port)
            .validate_inputs(validate_inputs);

        if let Some(version) = config.version.as_deref() {
            builder = builder.version(version);
        }
        if let Some(tags) = config.tags {
            builder = builder.tags(tags);
        }
        if let Some(prefix) = config.prefix.as_deref() {
            builder = builder.prefix(prefix);
        }
        if let Some(level) = log_level.as_deref() {
            builder = builder.log_level(level);
        }
        if let Some(strategy) = config.strategy.as_deref() {
            builder = builder.strategy(strategy);
        }

        // Forward previously-ignored ServeConfig fields to the builder.
        builder = builder.remote_gateway(config.remote_gateway);
        if let Some(governance) = config.governance {
            builder = builder.governance(governance);
        }
        if let Some(auth) = config.authenticator {
            builder = builder.authenticator_arc(auth);
        }
        // [D9-003] require_auth: caller's Some wins; bus fills None.
        if let Some(rq) = config.require_auth.or(bus.require_auth) {
            builder = builder.require_auth(rq);
        }
        if let Some(paths) = config.exempt_paths {
            builder = builder.exempt_paths(paths.into_iter().collect());
        }
        if let Some(redact) = config.redact_output {
            builder = builder.redact_output(redact);
        }
        // [D9-003] output_format is caller-only. Default is Json (handled by the
        // builder). [A-013] It is deliberately NOT read from the Config Bus —
        // Python and TypeScript publish no such key, see `config::mcp_defaults`.
        if let Some(fmt) = config.output_format {
            builder = builder.output_format(fmt);
        }
        // observability — extract bool from `true`/`false` or `{ "enabled": bool }`
        // shapes and forward to APCoreMCPBuilder::observability(bool). Matches
        // apcore-mcp-python serve(observability: bool) parity. [D1-001]
        if let Some(obs) = config.observability.as_ref() {
            let enabled = obs
                .as_bool()
                .or_else(|| obs.get("enabled").and_then(|v| v.as_bool()))
                .unwrap_or(true);
            builder = builder.observability(enabled);
        }

        // [M-1] Forward newly-aligned ServeConfig fields to the builder.
        if let Some(trace) = config.trace {
            builder = builder.trace(trace);
        }
        if let Some(formatter) = config.output_formatter.clone() {
            builder = builder.output_formatter(
                crate::mcp::server::router::shared_to_output_formatter(formatter),
            );
        }

        // [M-1] Build ServeOptions so explorer/branding flags configured on the
        // convenience ServeConfig actually take effect (serve_with_options reads
        // explorer from ServeOptions, not from the builder config).
        let opts = ServeOptions {
            explorer: ExplorerOptions {
                explorer: config.explorer.unwrap_or(false),
                explorer_prefix: config
                    .explorer_prefix
                    .clone()
                    .unwrap_or_else(|| "/explorer".to_string()),
                explorer_title: config
                    .explorer_title
                    .clone()
                    .unwrap_or_else(|| "MCP Tool Explorer".to_string()),
                explorer_project_name: config.explorer_project_name.clone(),
                explorer_project_url: config.explorer_project_url.clone(),
                allow_execute: config.allow_execute.unwrap_or(false),
            },
            ..Default::default()
        };

        let mcp = builder.build()?;
        mcp.serve_with_options(opts)
    })
    .map_err(|error| APCoreMCPError::ServerError(error.to_string()))?
}

/// Convenience: build and serve in one call (async).
///
/// Constructs an [`APCoreMCP`] internally from the given backend source
/// and config, then calls [`APCoreMCP::async_serve`].
pub async fn async_serve(
    backend: impl Into<BackendSource>,
    config: AsyncServeConfig,
) -> Result<Router, APCoreMCPError> {
    // [D9-003] Same caller-wins precedence as serve(). async_serve does not
    // bind a transport (returns an axum Router), so transport/host/port are
    // not part of the resolved set here.
    let bus = read_scalar_config();
    let defaults = AsyncServeConfig::default();
    let name = if config.name != defaults.name {
        config.name.clone()
    } else {
        bus.name.unwrap_or(config.name.clone())
    };
    let validate_inputs = if config.validate_inputs != defaults.validate_inputs {
        config.validate_inputs
    } else {
        bus.validate_inputs.unwrap_or(config.validate_inputs)
    };
    let log_level = config.log_level.clone().or(bus.log_level);

    let mut builder = APCoreMCP::builder()
        .backend(backend)
        .name(&name)
        .validate_inputs(validate_inputs);

    if let Some(version) = config.version.as_deref() {
        builder = builder.version(version);
    }
    if let Some(tags) = config.tags {
        builder = builder.tags(tags);
    }
    if let Some(prefix) = config.prefix.as_deref() {
        builder = builder.prefix(prefix);
    }
    if let Some(level) = log_level.as_deref() {
        builder = builder.log_level(level);
    }
    if let Some(strategy) = config.strategy.as_deref() {
        builder = builder.strategy(strategy);
    }

    // Forward previously-ignored AsyncServeConfig fields to the builder.
    if let Some(governance) = config.governance {
        builder = builder.governance(governance);
    }
    if let Some(auth) = config.authenticator {
        builder = builder.authenticator_arc(auth);
    }
    // [D9-003] require_auth: caller's Some wins; bus fills None.
    if let Some(rq) = config.require_auth.or(bus.require_auth) {
        builder = builder.require_auth(rq);
    }
    if let Some(paths) = config.exempt_paths {
        builder = builder.exempt_paths(paths.into_iter().collect());
    }
    if let Some(redact) = config.redact_output {
        builder = builder.redact_output(redact);
    }
    // [D9-003] output_format is caller-only; see serve() and [A-013].
    if let Some(fmt) = config.output_format {
        builder = builder.output_format(fmt);
    }
    // observability — extract bool and forward; matches Python parity. [D1-002]
    if let Some(obs) = config.observability.as_ref() {
        let enabled = obs
            .as_bool()
            .or_else(|| obs.get("enabled").and_then(|v| v.as_bool()))
            .unwrap_or(true);
        builder = builder.observability(enabled);
    }

    // [M-1] Forward newly-aligned AsyncServeConfig fields to the builder.
    if let Some(trace) = config.trace {
        builder = builder.trace(trace);
    }
    if let Some(formatter) = config.output_formatter.clone() {
        builder = builder.output_formatter(crate::mcp::server::router::shared_to_output_formatter(
            formatter,
        ));
    }

    // [M-1] Build AsyncServeOptions so explorer/branding flags take effect.
    let opts = AsyncServeOptions {
        explorer: ExplorerOptions {
            explorer: config.explorer.unwrap_or(false),
            explorer_prefix: config
                .explorer_prefix
                .clone()
                .unwrap_or_else(|| "/explorer".to_string()),
            explorer_title: config
                .explorer_title
                .clone()
                .unwrap_or_else(|| "MCP Tool Explorer".to_string()),
            explorer_project_name: config.explorer_project_name.clone(),
            explorer_project_url: config.explorer_project_url.clone(),
            allow_execute: config.allow_execute.unwrap_or(false),
        },
        ..Default::default()
    };

    let mcp = builder.build()?;
    mcp.async_serve(opts).await
}

/// Convenience: convert a registry to OpenAI tool definitions without starting a server.
///
/// Constructs an [`APCoreMCP`] internally from the given backend source,
/// then calls [`APCoreMCP::to_openai_tools`].
#[cfg(feature = "mcp-openai")]
pub fn to_openai_tools(
    backend: impl Into<BackendSource>,
    config: OpenAIToolsConfig,
) -> Result<Vec<Value>, APCoreMCPError> {
    let mut builder = APCoreMCP::builder().backend(backend);

    if let Some(tags) = config.tags {
        builder = builder.tags(tags);
    }
    if let Some(prefix) = config.prefix.as_deref() {
        builder = builder.prefix(prefix);
    }

    let mcp = builder.build()?;
    mcp.to_openai_tools(config.embed_annotations, config.strict)
}

// ---- Tests ------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::ModuleDescriptor;
    use serde_json::json;

    // -- Test helpers ---------------------------------------------------------

    /// Attach the Kit ACL to an executor through Governed Assembly Mode.
    ///
    /// 0.35/0.3 retired the `ACL: AclProvider` bridge; every host path now
    /// supplies a Core `Authorizer` and an audit sink.
    #[cfg(feature = "mcp-host")]
    fn governed_executor(executor: Executor, acl: crate::config::ACL) -> Executor {
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::new(true, Some(64))));
        executor.with_governed(governance)
    }

    /// Mock module for testing.
    struct MockModule {
        desc: String,
    }

    impl MockModule {
        fn new(desc: &str) -> Self {
            Self {
                desc: desc.to_string(),
            }
        }
    }

    #[async_trait::async_trait]
    impl Module for MockModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"q": {"type": "string"}}})
        }
        fn output_schema(&self) -> Value {
            json!({})
        }
        fn description(&self) -> &str {
            &self.desc
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &apcore::context::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    struct ReferencedSensitiveModule {
        draft_seven: bool,
    }

    #[async_trait::async_trait]
    impl Module for ReferencedSensitiveModule {
        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }
        fn output_schema(&self) -> Value {
            let definitions = if self.draft_seven {
                "definitions"
            } else {
                "$defs"
            };
            let sensitive_ref = format!("#/{definitions}/Sensitive");
            let child_ref = if self.draft_seven {
                "child"
            } else {
                "child#scoped"
            };
            let mut child = json!({"$id":"child","$anchor":"scoped","type":"object",
                "properties":{"value":{"$ref":sensitive_ref}}});
            child[definitions] = json!({"Sensitive":{"type":"string","x-sensitive":true}});
            let mut schema = json!({"type":"object","$id":"apcore://test/reference",
                "properties":{"message":{"$ref":sensitive_ref},"payload":{"$ref":child_ref},
                    "rows":{"type":"array","items":{"$ref":format!("#/{definitions}/Row")}},
                    "public":{"type":"string"}}});
            schema[definitions] = json!({"Sensitive":{"type":"string","x-sensitive":true},
                "Child":child,"Row":{"type":"object","properties":{
                    "message":{"$ref":sensitive_ref},"label":{"type":"string"}}}});
            let prefix = json!([{"$ref":sensitive_ref},{"type":"string"}]);
            schema["$schema"] = json!(if self.draft_seven {
                "http://json-schema.org/draft-07/schema#"
            } else {
                "https://json-schema.org/draft/2020-12/schema"
            });
            schema["properties"]["positional"] = if self.draft_seven {
                json!({"type":"array","items":prefix,"additionalItems":{"$ref":sensitive_ref}})
            } else {
                json!({"type":"array","prefixItems":prefix,"items":{"$ref":sensitive_ref}})
            };
            schema
        }
        fn description(&self) -> &str {
            "Return referenced sensitive fields"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _context: &apcore::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(
                json!({"message":"reference-canary", "positional":["positional-reference-canary","visible","tail-reference-canary"], "payload":{"value":"scoped-reference-canary"}, "rows":[{"message":"nested-reference-canary","label":"visible"}],"public":"visible"}),
            )
        }
    }

    fn referenced_sensitive_http_app(draft_seven: bool) -> axum::Router {
        let registry = Arc::new(Registry::new());
        let module = ReferencedSensitiveModule { draft_seven };
        let descriptor = ModuleDescriptor {
            module_id: "demo.reference".into(),
            name: None,
            description: module.description().into(),
            documentation: None,
            input_schema: module.input_schema(),
            output_schema: module.output_schema(),
            version: "1.0.0".into(),
            tags: vec![],
            annotations: Some(ModuleAnnotations::default()),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register("demo.reference", Box::new(module), descriptor)
            .unwrap();
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Registry(registry))
            .build()
            .unwrap();
        let (server, _, _, options, _, _) = mcp.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, options).unwrap();
        Arc::new(TransportManager::new(None)).build_streamable_http_app(Arc::new(handler), None)
    }

    async fn referenced_sensitive_http_request(
        app: &axum::Router,
        version: &str,
        method: &str,
        params: Value,
    ) -> Value {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("mcp-protocol-version", version)
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    struct DiscoveryFixtureAuth;

    #[async_trait::async_trait]
    impl crate::mcp::auth::protocol::Authenticator for DiscoveryFixtureAuth {
        async fn authenticate(
            &self,
            headers: &std::collections::HashMap<String, String>,
        ) -> Option<apcore::Identity> {
            let role = headers.get("x-test-role")?.clone();
            Some(apcore::Identity::new(
                role.clone(),
                "user".into(),
                vec![role],
                std::collections::HashMap::new(),
            ))
        }
    }

    struct DiscoveryFixtureModule {
        property: String,
        annotations: ModuleAnnotations,
    }

    #[async_trait::async_trait]
    impl Module for DiscoveryFixtureModule {
        fn description(&self) -> &str {
            "Governed tool"
        }

        fn annotations(&self) -> ModuleAnnotations {
            self.annotations.clone()
        }

        fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
            self.annotations.streaming.then_some(self)
        }

        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }

        fn output_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {(&self.property): {"type": "string", "x-sensitive": true}},
                "required": [&self.property],
                "additionalProperties": false
            })
        }

        async fn execute(
            &self,
            _: Value,
            _: &apcore::Context<Value>,
        ) -> Result<Value, apcore::ModuleError> {
            Ok(json!({(&self.property): "local-redaction-fixture"}))
        }
    }

    impl apcore::StreamingModule for DiscoveryFixtureModule {
        fn stream_typed(&self, _: Value, _: &apcore::Context<Value>) -> apcore::ChunkStream {
            Box::pin(futures::stream::iter([Ok(
                json!({(&self.property): "local-redaction-fixture"}),
            )]))
        }
    }

    fn register_discovery_fixture(
        registry: &Registry,
        id: &str,
        property: &str,
        annotations: ModuleAnnotations,
    ) {
        let module = DiscoveryFixtureModule {
            property: property.to_owned(),
            annotations,
        };
        let descriptor = ModuleDescriptor {
            module_id: id.into(),
            name: None,
            description: format!("Current tool uses {property}"),
            documentation: Some(format!("Current documentation: {property}")),
            input_schema: json!({
                "type":"object",
                "properties": {(property): {"$ref":"#/$defs/Text"}},
                "$defs": {"Text": {"type":"string"}}
            }),
            output_schema: module.output_schema(),
            version: "1.0.0".into(),
            tags: vec![],
            annotations: Some(module.annotations()),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry.register(id, Box::new(module), descriptor).unwrap();
    }

    async fn discovery_http_request(
        app: &axum::Router,
        role: &str,
        method: &str,
        params: Value,
    ) -> Value {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("mcp-protocol-version", "2025-06-18")
            .header("x-test-role", role)
            .body(Body::from(
                json!({
                    "jsonrpc":"2.0","id":1,"method":method,"params":params
                })
                .to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_http_discovery_filters_tools_and_resources_for_each_identity() {
        let registry = Arc::new(Registry::new());
        register_discovery_fixture(
            &registry,
            "demo.governed",
            "stale",
            ModuleAnnotations::default(),
        );
        register_discovery_fixture(
            &registry,
            "demo.conditional",
            "mode",
            ModuleAnnotations::default(),
        );
        register_discovery_fixture(
            &registry,
            "demo.hidden",
            "secret",
            ModuleAnnotations {
                discoverable: false,
                ..Default::default()
            },
        );
        register_discovery_fixture(
            &registry,
            "demo.requires_approval",
            "mode",
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            },
        );
        let mut conditional_deny = crate::config::ACLRule::new(
            vec!["@external".into()],
            vec!["demo.conditional".into()],
            "deny",
        );
        conditional_deny.conditions = Some(json!({"arguments":{"has_key":["mode"]}}));
        let mut rule = crate::config::ACLRule::new(
            vec!["@external".into()],
            vec!["demo.*".into(), "system.manifest.search".into()],
            "allow",
        );
        rule.conditions = Some(json!({"roles":["reader"]}));
        let executor = governed_executor(
            Executor::new_default(Arc::clone(&registry)),
            crate::config::ACL::new(vec![conditional_deny.clone(), rule.clone()], "deny", None),
        );
        let mut kit_conditional = crate::config::ACLRule::new(
            vec!["@external".into()],
            vec!["demo.conditional".into()],
            "deny",
        );
        kit_conditional.conditions = Some(json!({"arguments":{"has_key":["mode"]}}));
        let mut kit_rule = crate::config::ACLRule::new(
            vec!["@external".into()],
            vec!["demo.*".into(), "system.manifest.search".into()],
            "allow",
        );
        kit_rule.conditions = Some(json!({"roles":["reader"]}));
        let kit_acl =
            crate::config::ACL::try_new(vec![kit_conditional, kit_rule], "deny", None).unwrap();
        let mut options = crate::ops::RegisterSysModulesOptions::default();
        options
            .initial_config
            .insert("sys_modules.enabled".to_string(), json!(true));
        options.include_control = Some(true);
        options.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(kit_acl)));
        crate::ops::register_sys_modules(&registry, options).unwrap();
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(Arc::new(executor)))
            .build()
            .unwrap();
        let (server, _, _, options, _, _) = mcp.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, options).unwrap();
        let app = Arc::new(TransportManager::new(None))
            .build_streamable_http_app(Arc::new(handler), None)
            .layer(crate::mcp::auth::middleware::AuthMiddlewareLayer::new(
                Arc::new(DiscoveryFixtureAuth),
            ));
        for role in ["observer", "reader"] {
            let initialized = discovery_http_request(&app, role, "initialize", json!({
                "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
            })).await;
            assert!(initialized.get("result").is_some());
        }
        for role in ["observer", "reader", "observer"] {
            let response = discovery_http_request(&app, role, "tools/list", json!({})).await;
            let tools = response["result"]["tools"].as_array().unwrap();
            assert_eq!(
                tools.iter().any(|tool| tool["name"] == "demo.governed"),
                role == "reader"
            );
            assert!(tools.iter().any(|tool| tool["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("__apcore_task_"))));
            assert!(!tools.iter().any(|tool| {
                tool["name"] == "demo.conditional" || tool["name"] == "demo.hidden"
            }));
            let approval_tool = tools
                .iter()
                .find(|tool| tool["name"] == "demo.requires_approval");
            assert_eq!(approval_tool.is_some(), role == "reader");
            if let Some(tool) = approval_tool {
                assert_eq!(tool["_meta"]["requiresApproval"], true);
            }
            let resources = discovery_http_request(&app, role, "resources/list", json!({})).await;
            assert_eq!(
                resources["result"]["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|resource| resource["uri"] == "docs://demo.governed"),
                role == "reader"
            );
            let doc = discovery_http_request(
                &app,
                role,
                "resources/read",
                json!({"uri":"docs://demo.governed"}),
            )
            .await;
            assert_eq!(doc.get("result").is_some(), role == "reader");
            for uri in ["docs://demo.conditional", "docs://demo.hidden"] {
                assert!(!resources["result"]["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|resource| resource["uri"] == uri));
                let rejected =
                    discovery_http_request(&app, role, "resources/read", json!({"uri":uri})).await;
                assert!(rejected.get("error").is_some());
            }
            let called = discovery_http_request(
                &app,
                role,
                "tools/call",
                json!({"name":"demo.governed", "arguments":{}}),
            )
            .await;
            assert_eq!(called["result"]["isError"], role != "reader");
            assert_eq!(
                tools
                    .iter()
                    .any(|tool| tool["name"] == "system.manifest.search"),
                role == "reader"
            );
            let searched = discovery_http_request(
                &app,
                role,
                "tools/call",
                json!({"name":"system.manifest.search","arguments":{"prefix":"demo."}}),
            )
            .await;
            assert_eq!(searched["result"]["isError"], role != "reader");
            if role == "reader" {
                let page: Value = serde_json::from_str(
                    searched["result"]["content"][0]["text"].as_str().unwrap(),
                )
                .unwrap();
                assert_eq!(page["items"].as_array().unwrap().len(), 2);
                assert_eq!(page["items"][0]["module_id"], "demo.governed");
                assert_eq!(page["items"][1]["module_id"], "demo.requires_approval");
                assert_eq!(page["items"][1]["access_hint"], "requires_approval");
                assert_eq!(page["next_cursor"], Value::Null);
                let approval = discovery_http_request(
                    &app,
                    role,
                    "tools/call",
                    json!({"name":"demo.requires_approval","arguments":{}}),
                )
                .await;
                assert_eq!(approval["result"]["isError"], true);
            }
        }
        assert!(registry.unregister("demo.governed").unwrap());
        register_discovery_fixture(
            &registry,
            "demo.governed",
            "fresh",
            ModuleAnnotations::default(),
        );
        register_discovery_fixture(
            &registry,
            "demo.unpublished",
            "new",
            ModuleAnnotations::default(),
        );
        let listing = discovery_http_request(&app, "reader", "tools/list", json!({})).await;
        let tools = listing["result"]["tools"].as_array().unwrap();
        assert!(!tools.iter().any(|tool| tool["name"] == "demo.unpublished"));
        let docs = discovery_http_request(&app, "reader", "resources/list", json!({})).await;
        assert!(!docs["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|resource| resource["uri"] == "docs://demo.unpublished"));
        let unknown_doc = discovery_http_request(
            &app,
            "reader",
            "resources/read",
            json!({"uri":"docs://demo.unpublished"}),
        )
        .await;
        assert!(unknown_doc.get("error").is_some());
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == "demo.governed")
            .unwrap();
        assert_eq!(
            tool["inputSchema"]["properties"]["fresh"]["$ref"],
            "#/$defs/Text"
        );
        assert!(tool["inputSchema"]["properties"].get("stale").is_none());
        assert_eq!(tool["outputSchema"]["required"], json!(["fresh"]));
        let response = discovery_http_request(
            &app,
            "reader",
            "tools/call",
            json!({"name":"demo.governed","arguments":{}}),
        )
        .await;
        let result = &response["result"];
        let safe = json!({"fresh": apcore::executor::REDACTED_VALUE});
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(result["structuredContent"], safe);
        assert_eq!(
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
            safe
        );
        assert!(!response.to_string().contains("local-redaction-fixture"));
        let doc = discovery_http_request(
            &app,
            "reader",
            "resources/read",
            json!({"uri":"docs://demo.governed"}),
        )
        .await;
        assert_eq!(
            doc["result"]["contents"][0]["content"],
            "Current documentation: fresh"
        );
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_traced_discovery_uses_governed_authorizer() {
        let registry = Arc::new(Registry::new());
        register_discovery_fixture(
            &registry,
            "demo.streaming",
            "label",
            ModuleAnnotations {
                streaming: true,
                ..Default::default()
            },
        );
        register_discovery_fixture(
            &registry,
            "demo.unary",
            "label",
            ModuleAnnotations::default(),
        );
        register_discovery_fixture(
            &registry,
            "demo.background",
            "label",
            ModuleAnnotations {
                extra: std::collections::HashMap::from([("mcp_async".into(), json!(true))]),
                ..Default::default()
            },
        );
        let mut rule =
            crate::config::ACLRule::new(vec!["@external".into()], vec!["demo.*".into()], "allow");
        rule.conditions = Some(json!({"roles":["reader"]}));
        let executor = governed_executor(
            Executor::new_default(registry),
            crate::config::ACL::new(vec![rule], "deny", None),
        );
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(executor))
            .trace(true)
            .build()
            .unwrap();
        let (server, _, _, options, _, _) = mcp.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, options).unwrap();
        let app = Arc::new(TransportManager::new(None))
            .build_streamable_http_app(Arc::new(handler), None)
            .layer(crate::mcp::auth::middleware::AuthMiddlewareLayer::new(
                Arc::new(DiscoveryFixtureAuth),
            ));

        let initialized = discovery_http_request(
            &app, "reader", "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}),
        ).await;
        assert!(initialized.get("result").is_some());
        let stream = discovery_http_request(
            &app,
            "reader",
            "tools/call",
            json!({"name":"demo.streaming","arguments":{}}),
        )
        .await;
        assert_eq!(stream["result"]["isError"], false, "{stream}");
        let background = discovery_http_request(
            &app,
            "reader",
            "tools/call",
            json!({"name":"demo.background","arguments":{}}),
        )
        .await;
        assert_eq!(background["result"]["isError"], false, "{background}");
        let task: Value =
            serde_json::from_str(background["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert!(task["task_id"].is_string());

        let listing = discovery_http_request(&app, "reader", "tools/list", json!({})).await;
        let tools = listing["result"]["tools"].as_array().unwrap();
        for name in ["demo.streaming", "demo.background", "demo.unary"] {
            assert!(tools.iter().any(|tool| tool["name"] == name), "{name}");
        }
    }

    #[tokio::test]
    async fn test_governed_mcp_redacts_referenced_sensitive_output() {
        for draft_seven in [false, true] {
            let app = referenced_sensitive_http_app(draft_seven);
            for version in ["2024-11-05", "2025-03-26", "2025-06-18"] {
                let initialize = referenced_sensitive_http_request(&app,version,"initialize",json!({
                "protocolVersion":version,"capabilities":{},"clientInfo":{"name":"legacy-client","version":"1"}
            })).await;
                assert_eq!(initialize["result"]["protocolVersion"], version);
                assert_eq!(
                    initialize["result"]["serverInfo"]["version"],
                    env!("CARGO_PKG_VERSION")
                );
                let listing =
                    referenced_sensitive_http_request(&app, version, "tools/list", json!({})).await;
                let tool = listing["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|tool| tool["name"] == "demo.reference")
                    .unwrap();
                assert_eq!(tool.get("outputSchema").is_some(), version == "2025-06-18");
                let response = referenced_sensitive_http_request(
                    &app,
                    version,
                    "tools/call",
                    json!({
                        "name":"demo.reference","arguments":{}
                    }),
                )
                .await;
                let result = &response["result"];
                assert_eq!(result["isError"], false);
                let text: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(text["message"], apcore::executor::REDACTED_VALUE);
                assert_eq!(text["payload"]["value"], apcore::executor::REDACTED_VALUE);
                assert_eq!(text["rows"][0]["message"], apcore::executor::REDACTED_VALUE);
                assert_eq!(text["rows"][0]["label"], "visible");
                assert_eq!(text["public"], "visible");
                assert_eq!(
                    text["positional"],
                    json!([
                        apcore::executor::REDACTED_VALUE,
                        "visible",
                        apcore::executor::REDACTED_VALUE
                    ])
                );
                assert!(!response.to_string().contains("reference-canary"));
                if version == "2025-06-18" {
                    assert_eq!(result["structuredContent"], text);
                } else {
                    assert!(result.get("structuredContent").is_none());
                }
            }
        }
    }

    #[tokio::test]
    async fn wire_phase_b_keeps_approval_credentials_in_response_metadata() {
        for native_stream in [false, true] {
            for final_scope in [false, true] {
                verify_wire_phase_b(native_stream, final_scope).await;
            }
        }
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn signed_delegation_controls_live_mcp_discovery_and_invocation() {
        use axum::body::{to_bytes, Body};
        use axum::http::{Request, StatusCode};
        use jsonwebtoken::{EncodingKey, Header};
        use tower::ServiceExt;

        const SECRET: &str = "mcp-delegation-wire-test";
        let mut grant = crate::config::ACLRule::new(
            vec!["@external".into()],
            vec!["demo.echo".into()],
            "allow",
        );
        grant.conditions =
            Some(json!({"scopes": ["echo"], "roles": ["worker"], "subject_roles": ["reviewer"]}));
        let acl = crate::config::ACL::new(vec![grant], "deny", None);
        let mut governed = apcore::GovernedConfig::default();
        governed.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
        governed.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        let registry = Arc::new(make_test_registry(vec![("demo.echo", "Echo", vec![])]));
        let auth = crate::mcp::JWTAuthenticator::new(
            SECRET,
            None,
            Some("mcp".into()),
            Some("issuer".into()),
            None,
            None,
            None,
        )
        .with_delegated_claims(crate::mcp::DelegatedClaims {
            actor_roles_claim: Some("roles".into()),
            ..Default::default()
        });
        let app = APCoreMCP::builder()
            .backend(registry)
            .governance(governed)
            .authenticator(auth)
            .build()
            .unwrap()
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap();
        let token = |scope, actor_roles| {
            jsonwebtoken::encode(&Header::default(), &json!({
            "sub": "alice", "iss": "issuer", "aud": "mcp", "exp": jsonwebtoken::get_current_timestamp() + 120,
            "scope": scope, "roles": ["reviewer"], "act": {"sub": "worker", "roles": actor_roles, "act": {"sub": "prior", "roles": ["worker"]}}
        }), &EncodingKey::from_secret(SECRET.as_bytes())).unwrap()
        };
        let rpc = |bearer: String, method, params| {
            let request = Request::post("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {bearer}"))
                .body(Body::from(
                    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
                        .to_string(),
                ))
                .unwrap();
            app.clone().oneshot(request)
        };
        let call = json!({"name": "demo.echo", "arguments": {"q": "hello"}, "_meta": {"identity": {"id": "forged", "type": "user", "scopes": ["echo"]}}});
        for (bearer, allowed) in [
            (token("echo other", vec!["worker"]), true),
            (token("other", vec!["worker"]), false),
            (token("echo", vec![]), false),
        ] {
            let response = rpc(bearer.clone(), "tools/list", json!({})).await.unwrap();
            let result: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(
                result["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "demo.echo"),
                allowed
            );
            let response = rpc(bearer, "tools/call", call.clone()).await.unwrap();
            let result: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(result["result"]["isError"], !allowed, "{result}");
        }
        let invalid = rpc("invalid".into(), "tools/list", json!({}))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn phase_b_rejects_legacy_strategy_presets() {
        use crate::mcp::approval_store::InMemoryApprovalStore;

        let result = APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .strategy("internal")
            .trace(true)
            .approval_store(Arc::new(InMemoryApprovalStore::new()))
            .build();
        assert!(matches!(result, Err(APCoreMCPError::Config(message))
            if message.contains("strategy preset")));
    }

    #[tokio::test]
    async fn phase_b_approval_requires_an_identity_aware_transport() {
        let bridge = APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .transport("sse")
            .approval_store(Arc::new(
                crate::mcp::approval_store::InMemoryApprovalStore::new(),
            ))
            .build()
            .unwrap();
        let result = bridge.serve_async().await;
        assert!(matches!(result, Err(APCoreMCPError::Config(message))
            if message == "Phase B approval requires stdio or Streamable HTTP"));
    }

    async fn verify_wire_phase_b(native_stream: bool, final_scope: bool) {
        use crate::mcp::approval_store::{ApprovalStore, InMemoryApprovalStore};
        use crate::mcp::auth::middleware::AUTH_IDENTITY;
        use crate::mcp::server::transport::McpHandler;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Render(Arc<AtomicUsize>, bool, bool);

        #[async_trait::async_trait]
        impl apcore::Module for Render {
            fn input_schema(&self) -> Value {
                json!({
                    "type": "object", "properties": {"label": {"type": "string"}},
                    "required": ["label"], "additionalProperties": false
                })
            }

            fn output_schema(&self) -> Value {
                json!({"type": "object"})
            }

            fn description(&self) -> &str {
                "Render a sample label"
            }

            fn annotations(&self) -> apcore::ModuleAnnotations {
                apcore::ModuleAnnotations {
                    requires_approval: !self.2,
                    ..Default::default()
                }
            }

            async fn execute(
                &self,
                inputs: Value,
                _: &apcore::Context<Value>,
            ) -> Result<Value, apcore::ModuleError> {
                assert!(!self.1, "native module must stay on the streaming path");
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(inputs)
            }

            fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
                self.1.then_some(self)
            }
        }

        impl apcore::StreamingModule for Render {
            fn stream_typed(
                &self,
                inputs: Value,
                _: &apcore::Context<Value>,
            ) -> apcore::ChunkStream {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(futures::stream::iter([Ok(inputs)]))
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let registry = Arc::new(Registry::new());
        registry
            .register_module(
                "demo.render",
                Box::new(Render(Arc::clone(&calls), native_stream, final_scope)),
            )
            .unwrap();
        let store = Arc::new(InMemoryApprovalStore::new());
        let notified = Arc::new(AtomicUsize::new(0));
        let notices = Arc::clone(&notified);

        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(
            apcore::authorizer::CallbackAuthorizer::new(move |request| {
                let requires_approval =
                    final_scope && request.phase == apcore::AuthorizationPhase::PostValidation;
                async move {
                    Ok(if requires_approval {
                        apcore::authorizer::AccessDecision::new(
                            apcore::DecisionVerdict::RequireApproval,
                        )
                    } else {
                        apcore::authorizer::AccessDecision::allow()
                    })
                }
            })
            .with_visibility(|_, _, _| {
                Ok(apcore::authorizer::VisibilityDecision::new(
                    true,
                    apcore::VisibilityHint::Unknown,
                ))
            }),
        ));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::new(true, Some(64))));
        let executor = Executor::in_memory_governed(registry, governance);
        let bridge = APCoreMCP::builder()
            .backend(Arc::new(executor))
            .approval_store(store.clone())
            .approval_notify(move |_, _, _| {
                notices.fetch_add(1, Ordering::SeqCst);
            })
            .validate_inputs(true)
            .build()
            .unwrap();
        let (server, router, tools, init, _, _) = bridge.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, init).unwrap();
        let identity =
            apcore::Identity::new("editor".into(), "user".into(), vec![], Default::default());
        let arguments = json!({"label": "draft"});

        let explorer =
            bridge.build_explorer_config(&tools, &router, "/explorer", true, "Sample", None, None);
        let (content, is_error, _) =
            (explorer.handle_call.unwrap())("demo.render".into(), arguments.clone()).await;
        assert!(is_error);
        let denial = content[0]["text"].as_str().unwrap();
        assert!(denial.contains("[APPROVAL_DENIED]"), "{denial}");
        assert!(!denial.contains("Phase B approval requires a direct MCP tool call"));
        assert_eq!(notified.load(Ordering::SeqCst), 0);

        let call = |name, args, metadata| {
            handler.handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": args, "_meta": metadata}
            }))
        };

        let pending = AUTH_IDENTITY
            .scope(
                Some(identity.clone()),
                call("demo.render", arguments.clone(), json!({})),
            )
            .await
            .unwrap();
        assert_eq!(pending["result"]["isError"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let approval = &pending["result"]["_meta"]["apcore"]["approval"];
        let audit_id = approval["approvalId"].as_str().expect("public approval ID");
        assert_eq!(notified.load(Ordering::SeqCst), 1);
        let token = approval["resumeToken"]
            .as_str()
            .expect("caller resume credential");
        assert_ne!(audit_id, token);
        assert!(!pending["result"]["content"].to_string().contains(token));

        let poll = AUTH_IDENTITY
            .scope(
                Some(identity.clone()),
                call(
                    "__apcore_approval_check",
                    json!({"approval_id": audit_id}),
                    json!({}),
                ),
            )
            .await
            .unwrap();
        assert!(poll["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("pending"));
        assert!(!poll.to_string().contains(token));

        let other_identity =
            apcore::Identity::new("viewer".into(), "user".into(), vec![], Default::default());
        let other_poll = AUTH_IDENTITY
            .scope(
                Some(other_identity),
                call(
                    "__apcore_approval_check",
                    json!({"approval_id": audit_id}),
                    json!({}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(other_poll["result"]["isError"], false);
        let unavailable: Value =
            serde_json::from_str(other_poll["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(
            unavailable,
            json!({"approval_id": audit_id, "status": "rejected"})
        );

        let still_pending = AUTH_IDENTITY
            .scope(
                Some(identity.clone()),
                call(
                    "demo.render",
                    arguments.clone(),
                    json!({"approvalId": token}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(still_pending["result"]["isError"], true);
        assert!(!still_pending.to_string().contains(token));

        assert!(store.resolve(audit_id, true, None).await.unwrap());

        let invalid = AUTH_IDENTITY
            .scope(
                Some(identity.clone()),
                call(
                    "demo.render",
                    json!({"label": 5}),
                    json!({"approvalId": token}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let resumed = AUTH_IDENTITY
            .scope(
                Some(identity.clone()),
                call(
                    "demo.render",
                    arguments.clone(),
                    json!({"approvalId": token}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(resumed["result"]["isError"], false);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!resumed.to_string().contains(token));
        assert!(!resumed.to_string().contains("_approval_token"));

        let repeated = AUTH_IDENTITY
            .scope(
                Some(identity),
                call("demo.render", arguments, json!({"approvalId": token})),
            )
            .await
            .unwrap();
        assert_eq!(repeated["result"]["isError"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!repeated.to_string().contains(token));
    }

    struct CompletionFixture {
        entries: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl apcore::Module for CompletionFixture {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object", "required": ["value"], "properties": {
                "value": {"type": "integer"},
                "secret": {"type": "string", "x-sensitive": true}
            }})
        }

        fn description(&self) -> &'static str {
            "Return tracked chunks with a canonical aggregate"
        }

        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &apcore::Context<Value>,
        ) -> Result<Value, apcore::ModuleError> {
            panic!("native streaming must not be retried by unary execution")
        }

        fn as_streaming(&self) -> Option<&dyn apcore::StreamingModule> {
            Some(self)
        }

        fn stream(
            &self,
            inputs: Value,
            ctx: &apcore::Context<Value>,
        ) -> Option<apcore::ChunkStream> {
            Some(apcore::StreamingModule::stream_typed(self, inputs, ctx))
        }
    }

    impl apcore::StreamingModule for CompletionFixture {
        fn stream_typed(&self, inputs: Value, ctx: &apcore::Context<Value>) -> apcore::ChunkStream {
            self.entries
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if inputs["cancel_before_chunk"] == true {
                ctx.cancel_token.as_ref().unwrap().cancel();
                return Box::pin(futures::stream::pending());
            }
            if inputs["panic"] == true {
                return Box::pin(futures::stream::poll_fn(|_| {
                    panic!("simulated native producer panic")
                }));
            }
            if inputs["fail_before_chunk"] == true {
                return Box::pin(tokio_stream::once(Err(apcore::ModuleError::new(
                    apcore::ErrorCode::ModuleExecuteError,
                    "producer failed before its first chunk",
                )
                .with_retryable(true))));
            }
            let value = if inputs["invalid"] == true {
                json!("invalid")
            } else {
                json!(9)
            };
            Box::pin(tokio_stream::iter([
                Ok(
                    json!({"outer": {"inner": {"left": 1}}, "parts": [1], "secret": "progress-canary"}),
                ),
                Ok(json!({"outer": {"inner": {"right": 2}}, "parts": [2], "value": value})),
            ]))
        }
    }

    #[tokio::test]
    async fn governed_transport_only_projects_terminal_audit_failures() {
        use apcore::{AuditAck, AuditFailurePolicy, AuditPhase, AuditRecord, AuditSink};

        #[derive(Debug)]
        struct RejectPhase(AuditPhase);

        #[async_trait::async_trait]
        impl AuditSink for RejectPhase {
            async fn record(&self, entry: AuditRecord) -> Result<AuditAck, apcore::ModuleError> {
                if entry.phase == self.0 {
                    Ok(AuditAck::rejected(
                        entry.audit_id,
                        "fixture audit write failed",
                    ))
                } else {
                    Ok(AuditAck::ok(entry.audit_id))
                }
            }
        }

        for (policy, phase) in [
            (AuditFailurePolicy::FailClosed, AuditPhase::Outcome),
            (AuditFailurePolicy::FailOpen, AuditPhase::Outcome),
            (AuditFailurePolicy::FailOpen, AuditPhase::Intent),
        ] {
            let registry = Arc::new(Registry::new());
            register_discovery_fixture(
                &registry,
                "demo.unary",
                "secret",
                ModuleAnnotations::default(),
            );
            registry
                .register_module(
                    "demo.stream",
                    Box::new(CompletionFixture {
                        entries: Default::default(),
                    }),
                )
                .unwrap();
            let mut governance = apcore::GovernedConfig::default();
            governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
            governance.audit_sink = Some(Arc::new(RejectPhase(phase)));
            governance.audit_failure_policy = policy;
            let mcp = APCoreMCP::builder()
                .backend(registry)
                .governance(governance)
                .build()
                .unwrap();
            // Exercise the tool response shared by local stdio and HTTP, without exposing a permissive test executor.
            let (server, _, _, options, _, _) = mcp.build_server_components().unwrap();
            let handler = ServerHandler::from_server(&server, options).unwrap();
            let app = Arc::new(TransportManager::new(None))
                .build_streamable_http_app(Arc::new(handler), None);
            let closed = matches!(policy, AuditFailurePolicy::FailClosed);
            for (tool, arguments, module_outcome, expected_executed, module_code) in [
                ("demo.unary", json!({}), "ok", json!(true), None),
                ("demo.stream", json!({}), "ok", json!(true), None),
                (
                    "demo.stream",
                    json!({"fail_before_chunk": true}),
                    "error",
                    json!(true),
                    Some("MODULE_EXECUTE_ERROR"),
                ),
                (
                    "demo.stream",
                    json!({"cancel_before_chunk": true}),
                    "cancelled",
                    Value::Null,
                    Some("EXECUTION_CANCELLED"),
                ),
            ] {
                let response = discovery_http_request(
                    &app,
                    "reader",
                    "tools/call",
                    json!({
                        "name": tool,
                        "arguments": arguments,
                        "_meta": {"apcore": {"idempotency_key": "audit-recovery-fixture"}}
                    }),
                )
                .await;
                let result = &response["result"];
                let error = closed || module_code.is_some();
                assert_eq!(result["isError"], error, "{tool}: {response}");
                let meta = &result["_meta"]["apcore"];
                let recovery = &meta[if error {
                    "recovery"
                } else {
                    "audit_diagnostic"
                }];
                assert_eq!(
                    recovery["audit_status"],
                    if closed {
                        "post_commit_failed"
                    } else {
                        "dropped_fail_open"
                    },
                    "{tool}: {response}"
                );
                let execution_state = if expected_executed.is_null() {
                    "unknown"
                } else {
                    "executed"
                };
                assert_eq!(recovery["execution_state"], execution_state, "{response}");
                assert_eq!(recovery["executed"], expected_executed);
                assert_eq!(recovery["retryable"], false);
                assert_eq!(recovery["idempotency_key"], "audit-recovery-fixture");
                if error {
                    assert_eq!(
                        recovery["error_code"],
                        if closed {
                            "AUDIT_POST_COMMIT_FAILED"
                        } else {
                            module_code.unwrap()
                        }
                    );
                }
                assert_eq!(recovery["module_outcome"], module_outcome);
                assert_eq!(recovery["module_error_code"], json!(module_code));
                for field in ["audit_id", "attempt_id", "trace_id"] {
                    assert!(
                        recovery[field]
                            .as_str()
                            .is_some_and(|value| !value.is_empty()),
                        "{field}: {recovery}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn mcp_wire_uses_core_completion_for_progress_and_atomic_results() {
        use crate::mcp::server::transport::TransportManager;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let entries = Arc::new(AtomicUsize::new(0));
        let registry = Registry::new();
        registry
            .register_module(
                "demo.completion",
                Box::new(CompletionFixture {
                    entries: Arc::clone(&entries),
                }),
            )
            .unwrap();
        assert!(!registry
            .get_definition("demo.completion")
            .unwrap()
            .unwrap()
            .annotations
            .is_some_and(|annotations| annotations.streaming));
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::new(true, Some(64))));
        let executor = Executor::in_memory_governed(registry, governance);
        executor
            .update_setting("stream.max_merge_depth", &json!(1))
            .unwrap();
        #[derive(Debug)]
        struct TestCompletionObserver;
        impl apcore::OutcomeObserver for TestCompletionObserver {
            fn observe(&self, redacted_outcome: &Value) {
                if !redacted_outcome["error_code"].is_null() {
                    return;
                }
                assert_eq!(
                    redacted_outcome["redacted_output"]["outer"]["inner"],
                    json!({"right": 2})
                );
                if redacted_outcome["redacted_inputs"]["after_failure"] == true {
                    panic!("after failure");
                }
            }
        }
        executor.add_outcome_observer(Arc::new(TestCompletionObserver));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(Arc::new(executor)))
            .redact_output(true)
            .build()
            .unwrap();
        let (server, _, _, options, _, _) = mcp.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, options).unwrap();
        let (client, server) = tokio::io::duplex(8192);
        let (read, mut write) = tokio::io::split(client);
        let mut lines = BufReader::new(read).lines();
        let (r, w) = tokio::io::split(server);
        let task = tokio::spawn(async move {
            TransportManager::new(None)
                .run_stdio_with_io(r, w, &handler)
                .await
                .unwrap();
        });
        let decode = |line: String| serde_json::from_str::<Value>(&line).unwrap();
        let deadline = std::time::Duration::from_secs(3);

        for (id, progress, error) in [
            (1, true, None),
            (2, false, None),
            (3, true, Some("Output validation failed")),
            (4, true, None),
            (5, false, Some("executor panicked")),
            (6, false, None),
        ] {
            let mut request = json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
                    "name": "demo.completion", "arguments": {
                        "invalid": id == 3,
                        "after_failure": id == 4,
                        "panic": error == Some("executor panicked"),
                    }
                }
            });
            if progress {
                request["params"]["_meta"] = json!({"progressToken": "tracked"});
            }
            write
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();

            if progress {
                // 0.35 (P0-07): invalid chunk 2 (id == 3) is rejected before delivery, so only chunk 1 emits progress.
                let expected_progress = if id == 3 { 1 } else { 2 };
                for index in 1..=expected_progress {
                    let progress = decode(
                        tokio::time::timeout(deadline, lines.next_line())
                            .await
                            .unwrap()
                            .unwrap()
                            .unwrap(),
                    );
                    assert_eq!(progress["jsonrpc"], "2.0");
                    assert_eq!(progress["method"], "notifications/progress");
                    assert_eq!(progress["params"]["progressToken"], "tracked");
                    assert_eq!(progress["params"]["progress"], index);
                    assert!(!progress.to_string().contains("progress-canary"));
                }
            }
            let reply = decode(
                tokio::time::timeout(deadline, lines.next_line())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(reply["id"], id);
            assert_eq!(reply["result"]["isError"], error.is_some());
            let content = reply["result"]["content"][0]["text"].as_str().unwrap();
            if let Some(code) = error {
                assert!(
                    content.contains(code),
                    "request {id}: expected {code}, got {content}"
                );
                assert!(reply["result"].get("structuredContent").is_none());
            } else {
                assert_eq!(
                    serde_json::from_str::<Value>(content).unwrap(),
                    json!({
                        "outer": {"inner": {"right": 2}}, "parts": [2], "value": 9,
                        "secret": apcore::REDACTED_VALUE,
                    })
                );
            }
            assert_eq!(entries.load(Ordering::SeqCst), usize::try_from(id).unwrap());
        }
        write.shutdown().await.unwrap();
        tokio::time::timeout(deadline, task).await.unwrap().unwrap();
    }

    /// Create a test registry with the given modules.
    fn make_test_registry(modules: Vec<(&str, &str, Vec<String>)>) -> Registry {
        let registry = Registry::new();
        for (name, desc, tags) in modules {
            let module = Box::new(MockModule::new(desc));
            let descriptor = ModuleDescriptor {
                module_id: name.to_string(),
                name: None,
                description: desc.to_string(),
                documentation: None,
                input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                output_schema: json!({}),
                version: "1.0.0".to_string(),
                tags,
                annotations: Some(ModuleAnnotations::default()),
                examples: vec![],
                metadata: std::collections::HashMap::new(),
                display: None,
                sunset_date: None,
                dependencies: vec![],
                enabled: true,
            };
            registry
                .register_internal(name, module, descriptor)
                .unwrap();
        }
        registry
    }

    /// Create a test APCoreMCP with default config and an empty registry.
    fn make_test_apcore_mcp() -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig::default(),
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    /// Create a test APCoreMCP with a specific version.
    fn make_test_apcore_mcp_with_version(version: &str) -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig {
                version: Some(version.to_string()),
                ..Default::default()
            },
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    /// Create a test APCoreMCP with populated registry and tag filter.
    fn make_test_apcore_mcp_with_tags(tags: Vec<String>) -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![
            ("mod.public", "Public module", vec!["public".to_string()]),
            ("mod.private", "Private module", vec!["private".to_string()]),
            (
                "mod.both",
                "Both module",
                vec!["public".to_string(), "private".to_string()],
            ),
        ]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig {
                tags: Some(tags),
                ..Default::default()
            },
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    /// Create a test APCoreMCP with populated registry and prefix filter.
    fn make_test_apcore_mcp_with_prefix(prefix: &str) -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![
            ("my_tool.a", "Tool A", vec![]),
            ("my_tool.b", "Tool B", vec![]),
            ("other.c", "Tool C", vec![]),
        ]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig {
                prefix: Some(prefix.to_string()),
                ..Default::default()
            },
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    /// Create a test APCoreMCP with populated registry (no filters).
    fn make_test_apcore_mcp_with_modules() -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![
            ("mod.a", "Module A", vec!["api".to_string()]),
            ("mod.b", "Module B", vec!["internal".to_string()]),
        ]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig::default(),
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    // -- BackendSource tests --------------------------------------------------

    #[test]
    fn from_string_creates_extensions_dir() {
        let source: BackendSource = "./extensions".into();
        assert!(matches!(source, BackendSource::ExtensionsDir(_)));
    }

    #[test]
    fn from_pathbuf_creates_extensions_dir() {
        let source: BackendSource = PathBuf::from("./extensions").into();
        assert!(matches!(source, BackendSource::ExtensionsDir(_)));
    }

    #[test]
    fn from_str_ref_creates_extensions_dir() {
        let source = BackendSource::from("./my-ext");
        if let BackendSource::ExtensionsDir(p) = source {
            assert_eq!(p, PathBuf::from("./my-ext"));
        } else {
            panic!("expected ExtensionsDir");
        }
    }

    #[test]
    fn from_owned_string_creates_extensions_dir() {
        let source = BackendSource::from(String::from("./exts"));
        if let BackendSource::ExtensionsDir(p) = source {
            assert_eq!(p, PathBuf::from("./exts"));
        } else {
            panic!("expected ExtensionsDir");
        }
    }

    #[test]
    fn from_arc_registry_creates_registry_variant() {
        let reg = Arc::new(Registry::new());
        let source = BackendSource::from(reg.clone());
        assert!(matches!(source, BackendSource::Registry(_)));
    }

    #[test]
    fn from_arc_executor_creates_executor_variant() {
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));
        let source = BackendSource::from(exec.clone());
        assert!(matches!(source, BackendSource::Executor(_)));
    }

    #[test]
    fn backend_source_is_debug() {
        let source: BackendSource = "./ext".into();
        let debug_str = format!("{:?}", source);
        assert!(debug_str.contains("ExtensionsDir"));
    }

    // -- APCoreMCPConfig tests ------------------------------------------------

    #[test]
    fn default_config_has_expected_values() {
        let cfg = APCoreMCPConfig::default();
        assert_eq!(cfg.name, "apcore-mcp");
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 8000);
        assert_eq!(cfg.transport, "stdio");
        assert!(!cfg.validate_inputs);
        assert!(cfg.version.is_none());
        assert!(cfg.tags.is_none());
        assert!(cfg.prefix.is_none());
        assert!(cfg.require_auth);
        assert!(!cfg.allow_execute);
    }

    #[test]
    fn config_explorer_defaults() {
        let cfg = APCoreMCPConfig::default();
        assert!(!cfg.explorer);
        assert_eq!(cfg.explorer_prefix, "/explorer");
        assert_eq!(cfg.explorer_title, "APCore MCP Explorer");
        assert_eq!(cfg.explorer_project_name.as_deref(), Some("apcore-mcp"));
        assert_eq!(
            cfg.explorer_project_url.as_deref(),
            Some("https://github.com/apstack/apcore-kit/tree/main/rust/src/mcp")
        );
        assert!(!cfg.allow_execute);
    }

    #[test]
    fn config_is_clone() {
        let cfg = APCoreMCPConfig::default();
        let cfg2 = cfg.clone();
        assert_eq!(cfg.name, cfg2.name);
    }

    // -- APCoreMCPError tests -------------------------------------------------

    #[test]
    fn error_display_empty_name() {
        let err = APCoreMCPError::EmptyName;
        assert!(err.to_string().contains("name"));
    }

    #[test]
    fn error_display_name_too_long() {
        let err = APCoreMCPError::NameTooLong(300);
        assert!(err.to_string().contains("255"));
    }

    #[test]
    fn error_display_empty_tag() {
        let err = APCoreMCPError::EmptyTag;
        assert!(err.to_string().contains("tag"));
    }

    #[test]
    fn error_display_invalid_log_level() {
        let err = APCoreMCPError::InvalidLogLevel("VERBOSE".into());
        assert!(err.to_string().contains("VERBOSE"));
    }

    #[test]
    fn error_display_empty_prefix() {
        let err = APCoreMCPError::EmptyPrefix;
        assert!(err.to_string().contains("prefix"));
    }

    #[test]
    fn error_display_invalid_explorer_prefix() {
        let err = APCoreMCPError::InvalidExplorerPrefix;
        assert!(err.to_string().contains("explorer_prefix"));
    }

    #[test]
    fn error_display_backend_resolution() {
        let err = APCoreMCPError::BackendResolution("not found".into());
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn error_display_server_error() {
        let err = APCoreMCPError::ServerError("bind failed".into());
        assert!(err.to_string().contains("bind failed"));
    }

    #[test]
    fn error_is_std_error() {
        let err: Box<dyn std::error::Error> = Box::new(APCoreMCPError::EmptyName);
        assert!(err.to_string().contains("name"));
    }

    // -- Builder pattern tests (Task 4) ---------------------------------------

    #[test]
    fn builder_requires_backend() {
        let result = APCoreMCP::builder().build();
        assert!(result.is_err());
    }

    #[test]
    fn builder_rejects_empty_name() {
        let result = APCoreMCP::builder().backend("./ext").name("").build();
        assert!(matches!(result, Err(APCoreMCPError::EmptyName)));
    }

    #[test]
    fn builder_rejects_name_over_255() {
        let long = "a".repeat(256);
        let result = APCoreMCP::builder().backend("./ext").name(&long).build();
        assert!(matches!(result, Err(APCoreMCPError::NameTooLong(256))));
    }

    /// The 255 bound counts CHARACTERS, not UTF-8 bytes.
    ///
    /// Same defect class as A-D-FA-3 in `MCPServerFactory::create_server`, on
    /// the path the CLI actually takes: a 100-character CJK name measures 300
    /// bytes and was rejected here while Python (code points) and TypeScript
    /// (UTF-16 units) both accept it.
    #[test]
    fn builder_accepts_multibyte_name_under_the_char_limit() {
        // Escape form keeps this source file ASCII-only (apdev check-chars).
        let name: String = "\u{670D}".repeat(100);
        assert_eq!(name.len(), 300, "fixture must be multi-byte");
        APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .name(&name)
            .build()
            .expect("a 100-character name is within the 255-character limit");
    }

    #[test]
    fn builder_rejects_empty_tag() {
        let result = APCoreMCP::builder()
            .backend("./ext")
            .tags(vec!["".to_string()])
            .build();
        assert!(matches!(result, Err(APCoreMCPError::EmptyTag)));
    }

    #[test]
    fn builder_rejects_empty_prefix() {
        let result = APCoreMCP::builder().backend("./ext").prefix("").build();
        assert!(matches!(result, Err(APCoreMCPError::EmptyPrefix)));
    }

    #[test]
    fn builder_rejects_invalid_log_level() {
        let result = APCoreMCP::builder()
            .backend("./ext")
            .log_level("VERBOSE")
            .build();
        assert!(matches!(result, Err(APCoreMCPError::InvalidLogLevel(_))));
    }

    #[test]
    fn builder_accepts_valid_log_levels() {
        for level in &["DEBUG", "INFO", "WARNING", "ERROR", "CRITICAL"] {
            let result = APCoreMCP::builder()
                .backend("./ext")
                .log_level(level)
                .build();
            // May fail on backend resolution, but not on log level validation
            if let Err(e) = &result {
                assert!(!matches!(e, APCoreMCPError::InvalidLogLevel(_)));
            }
        }
    }

    #[test]
    fn builder_sets_all_config_fields() {
        let builder = APCoreMCP::builder()
            .name("test-server")
            .version("1.0.0")
            .tags(vec!["public".into()])
            .prefix("my_")
            .transport("streamable-http")
            .host("0.0.0.0")
            .port(9000)
            .validate_inputs(true)
            .require_auth(false);
        assert_eq!(builder.config.name, "test-server");
        assert_eq!(builder.config.version, Some("1.0.0".to_string()));
        assert_eq!(builder.config.tags, Some(vec!["public".to_string()]));
        assert_eq!(builder.config.prefix, Some("my_".to_string()));
        assert_eq!(builder.config.transport, "streamable-http");
        assert_eq!(builder.config.host, "0.0.0.0");
        assert_eq!(builder.config.port, 9000);
        assert!(builder.config.validate_inputs);
        assert!(!builder.config.require_auth);
    }

    #[test]
    fn builder_with_registry_backend_succeeds() {
        // [L-1] A pre-built `Arc<Registry>` is now a supported backend: it is
        // shared into an Executor via `Executor::new(Arc<Registry>, ..)`.
        let reg = Arc::new(make_test_registry(vec![("mod.a", "Module A", vec![])]));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Registry(reg))
            .build()
            .expect("Registry backend must build");
        // Tool discovery goes through the shared registry.
        assert!(mcp.tools().iter().any(|t| t == "mod.a"));
    }

    #[test]
    fn builder_rejects_unsupported_extensions_dir_backend() {
        let dir = tempfile::tempdir().unwrap();
        let result = APCoreMCP::builder().backend(dir.path().to_owned()).build();
        match result {
            Err(APCoreMCPError::BackendResolution(message)) => {
                assert!(message.contains("compiled registry"));
            }
            _ => panic!("an extensions path cannot supply native Rust modules"),
        }
    }

    #[test]
    fn builder_with_executor_backend_succeeds() {
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));
        let result = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .build();
        // Executor backend: stored registry is a placeholder (empty),
        // tool discovery uses executor.registry() via reg().
        assert!(result.is_ok());
    }

    #[cfg(feature = "mcp-host")]
    #[test]
    fn hosted_pipeline_rejects_raw_step_configuration() {
        let config = crate::config::Config::from_value(json!({
            "executor": {"default_timeout": 130},
            "mcp": {"pipeline": {"configure": {"execute": {"timeout_ms": 71}}}}
        }));
        let result = APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .build_with_pipeline_config(Some(&config));
        assert!(matches!(result, Err(APCoreMCPError::Config(_))));

        let config = crate::config::Config::from_value(json!({
            "executor": {"default_timeout": 130}
        }));
        let server = APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .build_with_pipeline_config(Some(&config))
            .unwrap();
        assert_eq!(server.executor.settings().default_timeout, 130);
    }

    #[cfg(feature = "mcp-host")]
    #[test]
    fn hosted_pipeline_validates_before_honoring_prebuilt_precedence() {
        let executor = Arc::new(Executor::in_memory_governed(
            Registry::new(),
            apcore::GovernedConfig::default(),
        ));
        let build = |config| {
            APCoreMCP::builder()
                .backend(Arc::clone(&executor))
                .build_with_pipeline_config(Some(config))
        };
        // 0.3.0 §3.2: mcp.pipeline is retired and fails closed with CONFIG_INVALID even with a prebuilt executor.
        let retired = crate::config::Config::from_value(json!({
            "mcp": {"pipeline": {"configure": {"execute": {"timeout_ms": 71}}}}
        }));
        let Err(APCoreMCPError::Config(error)) = build(&retired) else {
            panic!("retired mcp.pipeline key must fail startup");
        };
        assert!(error.contains("mcp.pipeline"), "{error}");

        let empty = crate::config::Config::from_value(json!({}));
        let server = build(&empty).expect("config without retired mcp.pipeline succeeds");
        assert!(Arc::ptr_eq(&executor, &server.executor));
    }

    #[cfg(feature = "mcp-host")]
    #[test]
    fn hosted_pipeline_enforces_configured_limits_before_startup() {
        let config = crate::config::Config::from_value(json!({
            "validation": {"pipeline": {"timeout_ms_max": 41}},
            "mcp": {"pipeline": {"configure": {"execute": {"timeout_ms": 71}}}}
        }));
        let result = APCoreMCP::builder()
            .backend(Arc::new(Registry::new()))
            .build_with_pipeline_config(Some(&config));
        let Err(APCoreMCPError::Config(error)) = result else {
            panic!("retired mcp.pipeline key must fail startup");
        };
        assert!(error.contains("CONFIG_INVALID"), "{error}");
    }

    #[test]
    fn builder_with_approval_store_advertises_meta_tool() {
        // [H-1] When an approval store is configured, the built server's tool
        // list must include the __apcore_approval_check meta-tool.
        use crate::mcp::approval_store::InMemoryApprovalStore;
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));
        let store = Arc::new(InMemoryApprovalStore::new());
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .approval_store(store)
            .build()
            .expect("build should succeed");
        assert!(mcp.executor.governance_state().approval_handler_configured);
        assert!(mcp.approval_store.is_some(), "store must be retained");
        let (_server, _router, tools, _init, _ver, _bridge) =
            mcp.build_server_components().expect("components");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(
            names.contains(&"__apcore_approval_check"),
            "approval meta-tool must be advertised; got {names:?}"
        );
    }

    #[test]
    fn builder_without_approval_store_omits_meta_tool() {
        // [H-1] Without an approval handler, the approval meta-tool must NOT
        // be advertised.
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .build()
            .expect("build should succeed");
        let (_server, _router, tools, _init, _ver, _bridge) =
            mcp.build_server_components().expect("components");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(
            !names.contains(&"__apcore_approval_check"),
            "approval meta-tool must be absent without a handler"
        );
    }

    // -- OutcomeObserver support tests (0.3 §3.2) ------------------------------

    #[tokio::test]
    async fn builder_outcome_observer_setter_installs_on_executor() {
        #[derive(Debug)]
        struct CountingObserver(Arc<std::sync::atomic::AtomicUsize>);
        impl apcore::OutcomeObserver for CountingObserver {
            fn observe(&self, _redacted_outcome: &Value) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let reg = make_test_registry(vec![("demo.obs", "Observable module", vec![])]);
        let mut gov = apcore::GovernedConfig::default();
        gov.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        gov.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        let exec = Arc::new(Executor::in_memory_governed(reg, gov));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        APCoreMCP::builder()
            .backend(BackendSource::Executor(exec.clone()))
            .outcome_observer(Arc::new(CountingObserver(hits.clone())))
            .build()
            .expect("build should succeed");
        let _ = exec.call("demo.obs", json!({}), None, None).await.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    // -- ACL support tests (Phase 1.2) -----------------------------------------

    #[cfg(feature = "mcp-host")]
    #[tokio::test]
    async fn builder_governed_acl_controls_registry_calls() {
        let registry = Arc::new(make_test_registry(vec![
            ("demo.explicit", "Allowed by explicit policy", vec![]),
            ("demo.yaml", "Allowed by YAML policy", vec![]),
        ]));
        let config = crate::config::Config::from_value(json!({
            "mcp": {"acl": {"default_effect": "deny", "rules": [{
                "callers": ["@external"], "targets": ["demo.yaml"], "effect": "allow"
            }]}}
        }));
        let acl = crate::config::ACL::try_new(
            vec![crate::config::ACLRule::new(
                vec!["@external".into()],
                vec!["demo.explicit".into()],
                "allow",
            )],
            "deny",
            None,
        )
        .unwrap();
        let mut governance = apcore::GovernedConfig::default();
        governance.audit_sink = Some(Arc::new(apcore::audit::InMemoryAuditSink::default()));
        for (builder, allowed, denied) in [
            (APCoreMCP::builder().acl(acl), "demo.explicit", "demo.yaml"),
            (APCoreMCP::builder(), "demo.yaml", "demo.explicit"),
        ] {
            let mcp = builder
                .backend(Arc::clone(&registry))
                .governance(governance.clone())
                .build_with_pipeline_config(Some(&config))
                .unwrap();
            let executor = mcp.executor();
            executor.call(allowed, json!({}), None, None).await.unwrap();
            let error = executor
                .call(denied, json!({}), None, None)
                .await
                .unwrap_err();
            assert_eq!(error.code, apcore::errors::ErrorCode::ACLDenied);
        }
    }

    #[cfg(feature = "mcp-host")]
    #[test]
    fn builder_governed_acl_respects_executor_authorizer() {
        let config = crate::config::Config::from_value(json!({
            "mcp": {"acl": {"default_effect": "allow"}}
        }));
        let authorizer: Arc<dyn apcore::Authorizer> =
            Arc::new(apcore::DenyAllAuthorizer::default());
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::clone(&authorizer));
        let executor = Arc::new(Executor::in_memory_governed(
            Registry::new(),
            governance.clone(),
        ));

        for builder in [
            APCoreMCP::builder().backend(Arc::clone(&executor)),
            APCoreMCP::builder()
                .backend(Arc::new(Registry::new()))
                .governance(governance.clone()),
        ] {
            let mcp = builder.build_with_pipeline_config(Some(&config)).unwrap();
            let installed = mcp.executor().governed_config().unwrap();
            assert!(Arc::ptr_eq(
                installed.authorizer.as_ref().unwrap(),
                &authorizer
            ));
        }

        for builder in [
            APCoreMCP::builder().backend(executor),
            APCoreMCP::builder()
                .backend(Arc::new(Registry::new()))
                .governance(governance),
        ] {
            let result = builder
                .acl(crate::config::ACL::default())
                .build_with_pipeline_config(Some(&config));
            assert!(matches!(result, Err(APCoreMCPError::Config(message))
                if message.to_lowercase().contains("authorizer")));
        }
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn builder_acl_setter_installs_on_executor() {
        use crate::config::{ACLRule, ACL};
        let reg = Arc::new(Registry::new());
        let acl = ACL::try_new(
            vec![ACLRule::new(
                vec!["role:admin".to_string()],
                vec!["sys.*".to_string()],
                "allow",
            )],
            "deny",
            None,
        )
        .unwrap();
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Registry(Arc::clone(&reg)))
            .acl(acl)
            .build()
            .expect("build should succeed");
        assert!(mcp.acl.is_some(), "expected retained ACL for diagnostics");
        let governed = mcp.executor().governed_config().expect("governed assembly");
        assert!(governed.authorizer.is_some(), "expected ACLAuthorizer");
        assert_eq!(mcp.acl.as_ref().unwrap().rules().len(), 1);
    }

    // ── FR-ACL-004 / §6.2.1 tier 2: rules that load cleanly and can protect
    // nothing. Before this fix, this bridge had no implementation at all —
    // zero hits for validate_rules/never_matches/tier-2 anywhere in src/,
    // tests/, or CHANGELOG.md. This test proves both that the diagnostic
    // fires and that its message uses RuleValidationFinding's real field
    // names (rule_index/condition_path/condition_key/effect — there is no
    // free-text reason field), which is the same shape bug that made the
    // Python bridge's already-wired warning render as `'?': ` before this
    // sync pass fixed it too.

    /// A `MakeWriter` that appends every write into a shared buffer, so a
    /// test can assert on `tracing::warn!` output without a global
    /// subscriber leaking into other tests.
    #[cfg(feature = "mcp-host")]
    #[derive(Clone, Default)]
    struct CaptureWriter(Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(feature = "mcp-host")]
    impl std::io::Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .expect("capture buffer lock")
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "mcp-host")]
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CaptureWriter {
        type Writer = CaptureWriter;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn build_server_components_warns_on_inert_acl_rule_with_real_field_names() {
        use crate::config::{ACLRule, ACL};

        let buffer = Arc::new(std::sync::Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_writer(CaptureWriter(Arc::clone(&buffer)))
            .with_ansi(false)
            .finish();

        let reg = Arc::new(Registry::new());
        // ["$not", "*"] has legal §6.2.1 arity (exactly one operand) and
        // matches nothing — the identical fail-open the shape closure alone
        // does not catch, which is exactly what tier 2 exists to report.
        let acl = ACL::try_new(
            vec![ACLRule::new(
                vec!["*".to_string()],
                vec!["$not".to_string(), "*".to_string()],
                "deny",
            )],
            "allow",
            None,
        )
        .unwrap();
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Registry(Arc::clone(&reg)))
            .acl(acl)
            .build()
            .expect("build should succeed");

        tracing::subscriber::with_default(subscriber, || {
            mcp.build_server_components().expect("components");
        });

        let output = String::from_utf8(buffer.lock().expect("capture buffer lock").clone())
            .expect("captured tracing output must be valid UTF-8");
        assert!(
            output.contains("mcp.acl.rules[0]"),
            "expected a tier-2 warning naming the rule; got: {output}"
        );
        assert!(
            output.contains("'targets'"),
            "expected the condition_path; got: {output}"
        );
        assert!(
            output.contains("'deny' rule protects nothing"),
            "expected the effect and reason; got: {output}"
        );
        assert!(
            !output.contains("'?'"),
            "the exact prior bug: a missing field defaulting to '?'; got: {output}"
        );
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn build_server_components_is_silent_when_every_acl_rule_matches_something() {
        use crate::config::{ACLRule, ACL};

        let buffer = Arc::new(std::sync::Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_writer(CaptureWriter(Arc::clone(&buffer)))
            .with_ansi(false)
            .finish();

        let reg = Arc::new(Registry::new());
        let acl = ACL::try_new(
            vec![ACLRule::new(
                vec!["*".to_string()],
                vec!["*".to_string()],
                "allow",
            )],
            "deny",
            None,
        )
        .expect("kit ACL");
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Registry(Arc::clone(&reg)))
            .acl(acl)
            .build()
            .expect("build should succeed");

        tracing::subscriber::with_default(subscriber, || {
            mcp.build_server_components().expect("components");
        });

        let output = String::from_utf8(buffer.lock().expect("capture buffer lock").clone())
            .expect("captured tracing output must be valid UTF-8");
        assert!(
            !output.contains("mcp.acl.rules"),
            "expected no tier-2 warning; got: {output}"
        );
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn builder_without_acl_leaves_executor_acl_unset() {
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));
        APCoreMCP::builder()
            .backend(BackendSource::Executor(exec.clone()))
            .build()
            .expect("build should succeed");
        // Note: Config Bus `mcp.acl` may be read here. Assert only the
        // caller-did-not-set-ACL path — if tests are run with a config file
        // that defines acl, this assertion is skipped.
        if crate::mcp::config::get_acl_config().is_none() {
            assert!(
                exec.governed_config().unwrap().authorizer.is_none(),
                "expected no ACL when none supplied"
            );
        }
    }

    // -- Struct and accessor tests (Task 5) -----------------------------------

    #[test]
    fn registry_returns_arc_ref() {
        let mcp = make_test_apcore_mcp();
        let reg = mcp.registry();
        // Should return &Arc<Registry>
        let _ = reg.list(None, None, None);
    }

    #[test]
    fn executor_returns_arc_ref() {
        let mcp = make_test_apcore_mcp();
        let _exec = mcp.executor();
        // Just verify it returns without panic
    }

    #[test]
    fn default_executor_uses_governed_assembly() {
        let mcp = make_test_apcore_mcp();
        assert!(mcp.executor().governance_state().governed_assembly);
        assert_eq!(mcp.executor().describe_pipeline().name, "governed");
    }

    #[test]
    fn tools_returns_module_ids() {
        let mcp = make_test_apcore_mcp_with_modules();
        let tools = mcp.tools();
        assert_eq!(tools.len(), 2);
        assert!(tools.contains(&"mod.a".to_string()));
        assert!(tools.contains(&"mod.b".to_string()));
    }

    #[test]
    fn tools_returns_empty_for_empty_registry() {
        let mcp = make_test_apcore_mcp();
        let tools = mcp.tools();
        assert!(tools.is_empty());
    }

    #[test]
    fn tools_filters_by_tags() {
        let mcp = make_test_apcore_mcp_with_tags(vec!["public".into()]);
        let tools = mcp.tools();
        // Should include mod.public and mod.both (both have "public" tag)
        assert!(tools.contains(&"mod.public".to_string()));
        assert!(tools.contains(&"mod.both".to_string()));
        assert!(!tools.contains(&"mod.private".to_string()));
    }

    #[test]
    fn tools_filters_by_prefix() {
        let mcp = make_test_apcore_mcp_with_prefix("my_tool.");
        let tools = mcp.tools();
        assert!(tools.contains(&"my_tool.a".to_string()));
        assert!(tools.contains(&"my_tool.b".to_string()));
        assert!(!tools.contains(&"other.c".to_string()));
    }

    // -- build_server_components tests (Task 6) -------------------------------

    #[test]
    fn build_server_components_returns_all_parts() {
        let mcp = make_test_apcore_mcp();
        let components = mcp.build_server_components();
        assert!(components.is_ok());
        let (_server, _router, _tools, _init_options, version, _bridge) = components.unwrap();
        assert!(!version.is_empty());
    }

    #[test]
    fn build_server_components_uses_custom_version() {
        let mcp = make_test_apcore_mcp_with_version("2.0.0");
        let (_, _, _, _, version, _) = mcp.build_server_components().unwrap();
        assert_eq!(version, "2.0.0");
    }

    #[test]
    fn build_server_components_defaults_to_crate_version() {
        let mcp = make_test_apcore_mcp();
        let (_, _, _, _, version, _) = mcp.build_server_components().unwrap();
        assert_eq!(version, crate::mcp::VERSION);
    }

    #[test]
    fn build_server_components_applies_tag_filter() {
        let mcp = make_test_apcore_mcp_with_tags(vec!["public".into()]);
        let (_, _, tools, _, _, _) = mcp.build_server_components().unwrap();
        // Only modules with "public" tag
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"mod.public"));
        assert!(names.contains(&"mod.both"));
        assert!(!names.contains(&"mod.private"));
    }

    #[test]
    fn build_server_components_applies_prefix_filter() {
        let mcp = make_test_apcore_mcp_with_prefix("my_tool.");
        let (_, _, tools, _, _, _) = mcp.build_server_components().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"my_tool.a"));
        assert!(names.contains(&"my_tool.b"));
        assert!(!names.contains(&"other.c"));
    }

    #[test]
    fn build_server_components_has_init_options() {
        let mcp = make_test_apcore_mcp_with_modules();
        let (_, _, _, init_options, _, _) = mcp.build_server_components().unwrap();
        assert_eq!(init_options.server_name, "apcore-mcp");
        assert_eq!(init_options.server_version, crate::mcp::VERSION);
        // Should have tools capability since we registered handlers
        assert!(init_options.capabilities.tools.is_some());
        // Should have resources capability since we registered resource handlers
        assert!(init_options.capabilities.resources.is_some());
    }

    #[test]
    fn build_server_components_server_has_handlers() {
        let mcp = make_test_apcore_mcp_with_modules();
        let (server, _, _, _, _, _) = mcp.build_server_components().unwrap();
        assert!(server.has_tool_handlers());
        assert!(server.has_resource_handlers());
    }

    #[test]
    fn build_server_components_tools_match_registry() {
        let mcp = make_test_apcore_mcp_with_modules();
        let (_, _, tools, _, _, _) = mcp.build_server_components().unwrap();
        let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        let registry_tools = mcp.tools();
        // Registry tools plus the 5 reserved `__apcore_*` meta-tools
        // auto-appended by the AsyncTaskBridge: 4 task-management tools
        // plus `__apcore_module_preview` (apcore 0.21 PROTOCOL_SPEC §5.6).
        assert_eq!(tools.len(), registry_tools.len() + 5);
        for name in &registry_tools {
            assert!(tool_names.contains(&name.as_str()));
        }
        for reserved in [
            "__apcore_task_submit",
            "__apcore_task_status",
            "__apcore_task_cancel",
            "__apcore_task_list",
            "__apcore_module_preview",
        ] {
            assert!(
                tool_names.contains(&reserved),
                "meta-tool {reserved} must be registered"
            );
        }
    }

    // -- serve-methods tests (Task 7) -----------------------------------------

    fn make_test_apcore_mcp_with_transport(transport: &str) -> APCoreMCP {
        let registry = Arc::new(make_test_registry(vec![]));
        let executor = Arc::new(Executor::new_default(Registry::new()));
        APCoreMCP {
            config: APCoreMCPConfig {
                transport: transport.to_string(),
                ..Default::default()
            },
            standalone_registry: Some(registry),
            executor,
            bound_entry: None,
            authenticator: None,
            metrics_collector: None,
            #[cfg(feature = "mcp-host")]
            auto_metrics: None,
            #[cfg(feature = "mcp-host")]
            auto_usage: None,
            output_formatter: None,
            approval_store: None,
            multi_round: None,
            artifact_store: None,
            #[cfg(feature = "mcp-host")]
            acl: None,
        }
    }

    #[test]
    fn serve_rejects_unknown_transport() {
        let mcp = make_test_apcore_mcp_with_transport("websocket");
        let result = mcp.serve();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("Unknown transport"));
    }

    #[test]
    fn serve_rejects_invalid_explorer_prefix() {
        let mcp = make_test_apcore_mcp();
        let result = mcp.serve_with_options(ServeOptions {
            explorer: ExplorerOptions {
                explorer: true,
                explorer_prefix: "no-slash".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(matches!(result, Err(APCoreMCPError::InvalidExplorerPrefix)));
    }

    /// `serve()` must carry the explorer configuration captured by the
    /// builder.
    ///
    /// It used to pass `ServeOptions::default()`, while `serve_with_options`
    /// reads explorer settings from its options argument — so every
    /// builder-configured explorer flag was silently dropped, including the
    /// CLI's `--explorer`, `--explorer-prefix` and `--allow-execute`.
    ///
    /// The fixture sets an invalid explorer prefix AND an unknown transport.
    /// The explorer check runs first, so the error names which options
    /// actually reached `serve_with_options`, and neither path starts a server.
    #[test]
    fn serve_carries_builder_explorer_config() {
        let mut mcp = make_test_apcore_mcp_with_transport("websocket");
        mcp.config.explorer = true;
        mcp.config.explorer_prefix = "no-slash".to_string();
        let result = mcp.serve();
        assert!(
            matches!(result, Err(APCoreMCPError::InvalidExplorerPrefix)),
            "serve() must pass the builder's explorer config through; got: {result:?}"
        );
    }

    /// Same for the async entry point.
    #[tokio::test]
    async fn serve_async_carries_builder_explorer_config() {
        let mut mcp = make_test_apcore_mcp_with_transport("websocket");
        mcp.config.explorer = true;
        mcp.config.explorer_prefix = "no-slash".to_string();
        let result = mcp.serve_async().await;
        assert!(
            matches!(result, Err(APCoreMCPError::InvalidExplorerPrefix)),
            "serve_async() must pass the builder's explorer config through; got: {result:?}"
        );
    }

    /// Explorer off in the config must stay off — the prefix is then
    /// irrelevant and the transport check is what fires.
    #[test]
    fn serve_leaves_explorer_off_when_the_builder_did_not_enable_it() {
        let mut mcp = make_test_apcore_mcp_with_transport("websocket");
        mcp.config.explorer_prefix = "no-slash".to_string();
        let result = mcp.serve();
        assert!(matches!(result, Err(APCoreMCPError::UnknownTransport(_))));
    }

    #[tokio::test]
    async fn network_entry_points_reject_legacy_executor_before_startup() {
        let mut mcp = make_test_apcore_mcp();
        mcp.authenticator = Some(Arc::new(test_network_authenticator()));
        for transport in ["streamable-http", "sse"] {
            mcp.config.transport = transport.into();
            let error = mcp
                .serve_with_options_async(ServeOptions::default())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("governed Executor"), "{error}");
        }
        let error = mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("governed Executor"), "{error}");
        mcp.config.transport = "stdio".into();
        mcp.config.remote_gateway = true;
        let error = mcp
            .serve_with_options_async(ServeOptions::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("governed Executor"), "{error}");
    }

    #[tokio::test]
    async fn async_serve_returns_router() {
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(make_test_registry(vec![(
                "demo.echo",
                "Echo",
                vec![],
            )])))
            .governance(test_network_governance())
            .authenticator(test_network_authenticator())
            .build()
            .unwrap();
        assert!(mcp.async_serve(AsyncServeOptions::default()).await.is_ok());
    }

    #[tokio::test]
    async fn governed_transport_only_dispatch_checks_identity_and_records_audit() {
        use apcore::authorizer::{
            AccessDecision, AuthorizationRequest, Authorizer, VisibilityDecision, VisibilityHint,
        };

        #[derive(Debug)]
        struct ReaderOnly;

        #[async_trait::async_trait]
        impl Authorizer for ReaderOnly {
            async fn authorize(
                &self,
                request: &AuthorizationRequest,
            ) -> Result<AccessDecision, apcore::ModuleError> {
                Ok(
                    if request
                        .context
                        .identity
                        .as_ref()
                        .is_some_and(|identity| identity.id() == "reader")
                    {
                        AccessDecision::allow()
                    } else {
                        AccessDecision::deny("Reader identity required")
                    },
                )
            }

            fn check_visibility(
                &self,
                _: &str,
                _: &ModuleDescriptor,
                context: &apcore::Context<Value>,
            ) -> Result<VisibilityDecision, apcore::ModuleError> {
                Ok(
                    if context
                        .identity
                        .as_ref()
                        .is_some_and(|identity| identity.id() == "reader")
                    {
                        VisibilityDecision::new(true, VisibilityHint::Allowed)
                    } else {
                        VisibilityDecision::denied("Reader identity required")
                    },
                )
            }
        }

        let registry = Arc::new(Registry::new());
        register_discovery_fixture(
            &registry,
            "demo.reader",
            "secret",
            ModuleAnnotations::default(),
        );
        register_discovery_fixture(
            &registry,
            "demo.reader_stream",
            "secret",
            ModuleAnnotations {
                streaming: true,
                ..Default::default()
            },
        );
        let audit = Arc::new(apcore::InMemoryAuditSink::default());
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(ReaderOnly));
        governance.audit_sink = Some(audit.clone());
        let app = APCoreMCP::builder()
            .backend(registry)
            .governance(governance)
            .authenticator(DiscoveryFixtureAuth)
            .build()
            .unwrap()
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap();

        let tools = discovery_http_request(&app, "observer", "tools/list", json!({})).await;
        assert!(!tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "demo.reader"));
        let args = json!({"name": "demo.reader", "arguments": {}});
        let denial = discovery_http_request(&app, "observer", "tools/call", args.clone()).await;
        assert_eq!(denial["result"]["isError"], true, "{denial}");
        let response = discovery_http_request(&app, "reader", "tools/call", args).await;
        assert!(response["result"].is_object(), "{response}");
        assert_ne!(response["result"]["isError"], true, "{response}");
        assert!(!response.to_string().contains("local-redaction-fixture"));
        let records = audit.records();
        assert!(
            records
                .iter()
                .any(|record| record.module_id == "demo.reader"
                    && record.outcome == apcore::AuditOutcome::Ok),
            "{records:?}"
        );

        audit.set_acknowledge(false);
        for tool in ["demo.reader", "demo.reader_stream"] {
            let failure = discovery_http_request(
                &app,
                "reader",
                "tools/call",
                json!({"name": tool, "arguments": {}}),
            )
            .await;
            assert_eq!(failure["result"]["isError"], true, "{failure}");
            let recovery = &failure["result"]["_meta"]["apcore"]["recovery"];
            assert_eq!(
                recovery["error_code"], "AUDIT_RESERVATION_FAILED",
                "{failure}"
            );
            assert_eq!(recovery["execution_state"], "not_executed");
            assert_eq!(recovery["executed"], false);
            assert_eq!(recovery["audit_status"], "reservation_failed");
            assert_eq!(recovery["module_outcome"], "unknown");
            assert_eq!(recovery["module_error_code"], Value::Null);
            assert_eq!(recovery["retryable"], false);
            for field in ["audit_id", "attempt_id", "trace_id"] {
                assert!(
                    recovery[field]
                        .as_str()
                        .is_some_and(|value| !value.is_empty()),
                    "{field}: {recovery}"
                );
            }
        }

        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let version = rmcp::model::ProtocolVersion::V_2026_07_28;
        let request_body = json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "demo.reader_stream", "arguments": {}, "_meta": {
                "apcore": {"idempotency_key": "modern-audit-fixture"},
                "io.modelcontextprotocol/protocolVersion": version,
                "io.modelcontextprotocol/clientInfo": {"name": "fixture", "version": "1.0"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }}
        });
        let request = Request::post("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "demo.reader_stream")
            .header("mcp-protocol-version", version.as_str())
            .header("x-test-role", "reader")
            .body(Body::from(request_body.to_string()))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let response: Value = serde_json::from_slice(&bytes).unwrap();
        let result = &response["result"];
        assert_eq!(result["resultType"], "complete", "{response}");
        assert_eq!(result["isError"], true, "{response}");
        let recovery = &result["_meta"]["apcore"]["recovery"];
        assert_eq!(
            recovery["error_code"], "AUDIT_RESERVATION_FAILED",
            "{response}"
        );
        assert_eq!(
            recovery["idempotency_key"], "modern-audit-fixture",
            "{response}"
        );
    }

    #[tokio::test]
    async fn governed_http_resumes_host_approval_only_once_for_the_bound_invocation() {
        use apcore::approval::{
            ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest,
            ApprovalResult, ApprovalVerification, InMemoryApprovalHandler,
        };
        use apcore::authorizer::StaticAllowlistAuthorizer;

        #[derive(Debug)]
        struct HostApproval {
            grants: InMemoryApprovalHandler,
            pending: std::sync::Mutex<Option<ApprovalBinding>>,
            audit_binding: std::sync::Mutex<Option<(String, String)>>,
        }

        #[async_trait::async_trait]
        impl apcore::ApprovalAuditCoordinator for HostApproval {
            async fn confirm_approval_audit(
                &self,
                correlation_id: &str,
                attempt_id: &str,
                _audit_id: &str,
                _receipt: Option<&str>,
            ) -> Result<apcore::AuditGateConfirmResult, apcore::ModuleError> {
                let confirmed = self.audit_binding.lock().unwrap().as_ref().is_some_and(
                    |(attempt, correlation)| attempt == attempt_id && correlation == correlation_id,
                );
                Ok(apcore::AuditGateConfirmResult {
                    confirmed,
                    gate_state: if confirmed {
                        apcore::ApprovalAuditGateState::Confirmed
                    } else {
                        apcore::ApprovalAuditGateState::Failed
                    },
                    reason: None,
                })
            }
        }

        #[async_trait::async_trait]
        impl ApprovalHandler for HostApproval {
            async fn request_approval(
                &self,
                request: &ApprovalRequest,
            ) -> Result<ApprovalResult, apcore::ModuleError> {
                self.pending.lock().unwrap().clone_from(&request.binding);
                let result = self.grants.request_approval(request).await?;
                *self.audit_binding.lock().unwrap() =
                    request.attempt_id.clone().zip(result.audit_id.clone());
                Ok(result)
            }

            async fn verify_approval(
                &self,
                credential: &str,
                binding: &ApprovalBinding,
                now_ms: i64,
            ) -> Result<ApprovalVerification, apcore::ModuleError> {
                self.grants
                    .verify_approval(credential, binding, now_ms)
                    .await
            }

            async fn consume_approval(
                &self,
                credential: &str,
                binding: &ApprovalBinding,
                now_ms: i64,
            ) -> Result<ApprovalConsumeResult, apcore::ModuleError> {
                self.grants
                    .consume_approval(credential, binding, now_ms)
                    .await
            }
        }

        let registry = Arc::new(Registry::new());
        register_discovery_fixture(
            &registry,
            "demo.review",
            "message",
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            },
        );
        let expected_namespace = registry.registry_namespace().to_string();
        let approval = Arc::new(HostApproval {
            grants: InMemoryApprovalHandler::new("pending"),
            pending: std::sync::Mutex::new(None),
            audit_binding: std::sync::Mutex::new(None),
        });
        let audit = Arc::new(apcore::InMemoryAuditSink::default());
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(StaticAllowlistAuthorizer::new([(
            None,
            "demo.review".to_owned(),
        )])));
        governance.audit_sink = Some(audit.clone());
        governance.approval_handler = Some(approval.clone());
        governance.approval_audit_coordinator = Some(approval.clone());
        let app = APCoreMCP::builder()
            .backend(registry)
            .governance(governance)
            .authenticator(DiscoveryFixtureAuth)
            .build()
            .unwrap()
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap();
        let call = |role, message, meta| {
            discovery_http_request(
                &app,
                role,
                "tools/call",
                json!({"name":"demo.review", "arguments":{"message":message}, "_meta":meta}),
            )
        };
        let pending = call("reviewer", "original", json!({})).await;
        assert_eq!(pending["result"]["isError"], true, "{pending}");
        assert!(
            pending.to_string().contains("APPROVAL_PENDING"),
            "{pending}"
        );
        let binding = approval.pending.lock().unwrap().take().unwrap();
        assert_eq!(binding.registry_namespace, expected_namespace);
        assert_eq!(binding.resolved_module_id, "demo.review");
        assert_eq!(binding.module_version, "1.0.0");
        assert!(!binding.version_slot.is_empty());
        assert!(binding.registration_generation >= 1);
        assert_eq!(binding.caller_id, None);
        assert_eq!(
            binding.identity_projection.as_deref(),
            Some("[\"user\",\"reviewer\"]")
        );
        assert!(!binding.canonical_args_digest.is_empty());
        assert_eq!(
            binding.digest_encoding_version,
            apcore::ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION
        );
        let credential = approval.grants.last_issued_credential().unwrap();
        assert!(!pending.to_string().contains(&credential));
        approval
            .grants
            .issue_grant(&credential, binding, "approved", None, None);

        let meta = json!({"approvalId": credential});
        for (role, message) in [("other", "original"), ("reviewer", "changed")] {
            let denied = call(role, message, meta.clone()).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(denied.to_string().contains("[APPROVAL_DENIED]"), "{denied}");
            assert!(!denied.to_string().contains("Approval binding mismatch"));
            assert!(!denied.to_string().contains(&credential));
        }
        let (first, second) = tokio::join!(
            call("reviewer", "original", meta.clone()),
            call("reviewer", "original", meta.clone()),
        );
        assert!(
            matches!(
                (
                    first["result"]["isError"].as_bool(),
                    second["result"]["isError"].as_bool()
                ),
                (Some(false), Some(true)) | (Some(true), Some(false))
            ),
            "{first}, {second}"
        );
        let replay = call("reviewer", "original", meta).await;
        assert_eq!(replay["result"]["isError"], true, "{replay}");
        assert!(replay.to_string().contains("[APPROVAL_DENIED]"), "{replay}");

        let records = audit.records();
        assert!(records
            .iter()
            .any(|record| record.outcome == apcore::AuditOutcome::Error
                && record.error_code.as_deref() == Some("APPROVAL_PENDING")
                && record.execution_state == apcore::ExecutionState::NotExecuted));
        assert_eq!(
            records
                .iter()
                .filter(|record| { record.execution_state == apcore::ExecutionState::Executed })
                .count(),
            1
        );
        assert!(!serde_json::to_string(&records)
            .unwrap()
            .contains(&credential));
    }

    fn test_network_authenticator() -> crate::mcp::JWTAuthenticator {
        crate::mcp::JWTAuthenticator::new("test-secret", None, None, None, None, None, None)
    }

    fn test_network_governance() -> apcore::GovernedConfig {
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::DenyAllAuthorizer::default()));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        governance
    }

    #[tokio::test]
    async fn authenticated_network_serving_rejects_an_unbound_or_closed_entry() {
        let registry = Arc::new(make_test_registry(vec![("demo.echo", "Echo", vec![])]));
        let executor =
            Executor::in_memory_governed(Arc::clone(&registry), test_network_governance());
        assert!(executor.remote_governance_ready());
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(executor))
            .authenticator(test_network_authenticator())
            .build()
            .unwrap();
        assert!(mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("remote BoundEntry"));

        let executor =
            Executor::in_memory_governed(Arc::clone(&registry), test_network_governance());
        let entry =
            crate::internal::remote_entry::bind_authorized_executor(executor, registry, "test-mcp")
                .unwrap();
        let server = APCoreMCP::builder()
            .backend(entry.clone())
            .authenticator(test_network_authenticator())
            .build()
            .unwrap();
        assert!(server
            .async_serve(AsyncServeOptions::default())
            .await
            .is_ok());
        entry.close();
        assert!(server
            .async_serve(AsyncServeOptions::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("remote BoundEntry"));
    }

    #[tokio::test]
    async fn network_serving_rejects_incomplete_posture_before_bind() {
        let build = |governance, authenticate, require_auth, exemptions| {
            let builder = APCoreMCP::builder()
                .backend(Arc::new(make_test_registry(vec![(
                    "demo.echo",
                    "Echo",
                    vec![],
                )])))
                .governance(governance)
                .require_auth(require_auth);
            let builder = if authenticate {
                builder.authenticator(test_network_authenticator())
            } else {
                builder
            };
            let builder = if let Some(path) = exemptions {
                builder.exempt_paths(HashSet::from([path]))
            } else {
                builder
            };
            builder.build().unwrap()
        };
        let mut permissive = test_network_governance();
        permissive.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        #[derive(Debug)]
        struct DiscardingAuditSink;
        #[async_trait::async_trait]
        impl apcore::AuditSink for DiscardingAuditSink {
            fn discards_records(&self) -> bool {
                true
            }
            async fn record(
                &self,
                entry: apcore::AuditRecord,
            ) -> Result<apcore::AuditAck, apcore::ModuleError> {
                Ok(apcore::AuditAck::ok(entry.audit_id))
            }
        }
        let mut noop_audit = test_network_governance();
        noop_audit.audit_sink = Some(Arc::new(DiscardingAuditSink));
        let mut fail_open = test_network_governance();
        fail_open.audit_failure_policy = apcore::AuditFailurePolicy::FailOpen;
        for (mcp, expected) in [
            (build(permissive, true, true, None), "governed Executor"),
            (build(noop_audit, true, true, None), "governed Executor"),
            (build(fail_open, true, true, None), "governed Executor"),
            (
                build(test_network_governance(), false, true, None),
                "Authenticator",
            ),
            (
                build(test_network_governance(), true, false, None),
                "Authenticator",
            ),
            (
                build(test_network_governance(), true, true, Some("/mcp".into())),
                "exemptions",
            ),
        ] {
            let error = mcp
                .async_serve(AsyncServeOptions::default())
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        let mut gateway = build(test_network_governance(), true, true, None);
        gateway.config.remote_gateway = true;
        let error = gateway
            .serve_with_options_async(ServeOptions::default())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no verified caller identity channel"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn async_serve_rejects_invalid_explorer_prefix() {
        let mcp = make_test_apcore_mcp();
        let result = mcp
            .async_serve(AsyncServeOptions {
                explorer: ExplorerOptions {
                    explorer: true,
                    explorer_prefix: "no-slash".into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await;
        assert!(matches!(result, Err(APCoreMCPError::InvalidExplorerPrefix)));
    }

    #[test]
    fn error_display_unknown_transport() {
        let err = APCoreMCPError::UnknownTransport("websocket".into());
        assert!(err.to_string().contains("Unknown transport"));
        assert!(err.to_string().contains("websocket"));
    }

    // -- to-openai-tools tests (Task 8) ---------------------------------------

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_returns_vec_of_values() {
        let mcp = make_test_apcore_mcp();
        let tools = mcp.to_openai_tools(false, false).unwrap();
        assert!(tools.is_empty() || tools.iter().all(|t| t.is_object()));
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_with_modules_returns_tools() {
        let mcp = make_test_apcore_mcp_with_modules();
        let tools = mcp.to_openai_tools(false, false).unwrap();
        assert_eq!(tools.len(), 2);
        for tool in &tools {
            assert!(tool.is_object());
            assert_eq!(tool["type"], "function");
            assert!(tool["function"]["name"].is_string());
            assert!(tool["function"]["description"].is_string());
        }
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_respects_tags() {
        let mcp = make_test_apcore_mcp_with_tags(vec!["public".into()]);
        let tools = mcp.to_openai_tools(false, false).unwrap();
        // Should only include modules with "public" tag (mod.public and mod.both)
        assert_eq!(tools.len(), 2);
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_respects_prefix() {
        let mcp = make_test_apcore_mcp_with_prefix("my_tool.");
        let tools = mcp.to_openai_tools(false, false).unwrap();
        // Should only include my_tool.a and my_tool.b
        assert_eq!(tools.len(), 2);
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_strict_flag() {
        let mcp = make_test_apcore_mcp_with_modules();
        let tools = mcp.to_openai_tools(false, true).unwrap();
        for tool in &tools {
            assert_eq!(tool["function"]["strict"], true);
        }
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn to_openai_tools_embed_annotations() {
        let mcp = make_test_apcore_mcp_with_modules();
        let tools_without = mcp.to_openai_tools(false, false).unwrap();
        let tools_with = mcp.to_openai_tools(true, false).unwrap();
        // Both should return the same number of tools
        assert_eq!(tools_without.len(), tools_with.len());
    }

    // -- convenience-functions tests (Task 9) ---------------------------------

    #[test]
    fn convenience_serve_config_has_defaults() {
        let cfg = ServeConfig::default();
        assert_eq!(cfg.transport, "stdio");
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 8000);
        assert_eq!(cfg.name, "apcore-mcp");
    }

    #[test]
    fn convenience_async_serve_config_has_defaults() {
        let cfg = AsyncServeConfig::default();
        assert_eq!(cfg.name, "apcore-mcp");
        assert!(cfg.version.is_none());
        assert!(cfg.tags.is_none());
        assert!(cfg.prefix.is_none());
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn convenience_openai_tools_config_has_defaults() {
        let cfg = OpenAIToolsConfig::default();
        assert!(!cfg.embed_annotations);
        assert!(cfg.strict);
        assert!(cfg.tags.is_none());
        assert!(cfg.prefix.is_none());
    }

    #[test]
    fn serve_options_default_has_no_callbacks() {
        let opts = ServeOptions::default();
        assert!(opts.on_startup.is_none());
        assert!(opts.on_shutdown.is_none());
        assert!(!opts.explorer.explorer);
    }

    #[test]
    fn async_serve_options_default() {
        let opts = AsyncServeOptions::default();
        assert!(!opts.explorer.explorer);
        assert_eq!(opts.explorer.explorer_prefix, "/explorer");
    }

    // -- build_registry_json tests (Task 8, helper) ---------------------------

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn build_registry_json_empty_registry() {
        let mcp = make_test_apcore_mcp();
        let json = mcp.build_registry_json();
        assert!(json.is_object());
        assert_eq!(json.as_object().unwrap().len(), 0);
    }

    #[test]
    #[cfg(feature = "mcp-openai")]
    fn build_registry_json_with_modules() {
        let mcp = make_test_apcore_mcp_with_modules();
        let json = mcp.build_registry_json();
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 2);
        assert!(obj.contains_key("mod.a"));
        assert!(obj.contains_key("mod.b"));

        let mod_a = &obj["mod.a"];
        assert!(mod_a["description"].is_string());
        assert!(mod_a["input_schema"].is_object());
        assert!(mod_a["tags"].is_array());
    }

    // ==================================================================
    // P0 #3: Observability auto-wiring
    // ==================================================================

    #[test]
    #[cfg(feature = "mcp-host")]
    fn observability_flag_auto_wires_collectors() {
        let executor = Arc::new(Executor::new_default(Registry::new()));
        let mcp = APCoreMCP::builder()
            .backend(executor)
            .name("obs-test")
            .observability(true)
            .build()
            .expect("build must succeed");
        assert!(
            mcp.auto_metrics.is_some(),
            "MetricsCollector should be auto-instantiated"
        );
        assert!(
            mcp.auto_usage.is_some(),
            "UsageCollector should be auto-instantiated"
        );
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn observability_off_does_not_wire_collectors() {
        let executor = Arc::new(Executor::new_default(Registry::new()));
        let mcp = APCoreMCP::builder()
            .backend(executor)
            .name("obs-off")
            .build()
            .expect("build must succeed");
        assert!(mcp.auto_metrics.is_none());
        assert!(mcp.auto_usage.is_none());
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn observability_metrics_has_export_prometheus() {
        use crate::mcp::server::transport::MetricsExporter;
        let executor = Arc::new(Executor::new_default(Registry::new()));
        let mcp = APCoreMCP::builder()
            .backend(executor)
            .name("obs-prom")
            .observability(true)
            .build()
            .expect("build must succeed");
        let metrics = mcp.auto_metrics.as_ref().unwrap().clone();
        // Exercise the blanket `impl MetricsExporter for MetricsCollector` so
        // the adapter is actually driven through the trait the bridge uses.
        let exporter: Arc<dyn MetricsExporter> = metrics;
        let exported = exporter.export_prometheus();
        // Empty collector is valid; just ensure the adapter is callable.
        assert!(exported.is_empty() || exported.contains("# HELP"));
    }

    #[test]
    #[cfg(feature = "mcp-host")]
    fn observability_usage_exposes_summaries() {
        use crate::mcp::server::transport::UsageExporter;
        let executor = Arc::new(Executor::new_default(Registry::new()));
        let mcp = APCoreMCP::builder()
            .backend(executor)
            .name("obs-usage")
            .observability(true)
            .build()
            .expect("build must succeed");
        let usage = mcp.auto_usage.as_ref().unwrap();
        let summary = usage.export_json();
        assert!(summary.get("modules").is_some());
    }

    // -- Issue D1-001: ServeConfig has extended fields -------------------------

    #[test]
    fn test_serve_config_default_has_all_fields() {
        // [D1-001] ServeConfig must have the key Python parity fields.
        // The 8 stub fields removed in D9-002 (`async_tasks`,
        // `async_max_concurrent`, `schema_converter`,
        // `annotation_mapper`, `error_mapper`, `on_startup`,
        // `on_shutdown`, `metrics_collector`) were never read by
        // `serve()` and used placeholder `Option<serde_json::Value>`
        // types that could not accept real callbacks. Lifecycle and
        // observability callbacks are wired through `ServeOptions`.
        let cfg = ServeConfig::default();
        assert_eq!(cfg.name, "apcore-mcp");
        assert!(cfg.authenticator.is_none());
        assert!(cfg.require_auth.is_none());
        assert!(cfg.exempt_paths.is_none());
        assert!(cfg.redact_output.is_none());
        assert!(cfg.observability.is_none());
    }

    #[test]
    fn test_serve_config_with_authenticator() {
        // [D1-001] ServeConfig must accept an authenticator field.
        use crate::mcp::auth::jwt::JWTAuthenticator;
        let auth: std::sync::Arc<dyn crate::mcp::auth::protocol::Authenticator> =
            std::sync::Arc::new(JWTAuthenticator::new(
                "test-secret",
                None,
                None,
                None,
                None,
                None,
                Some(true),
            ));
        let cfg = ServeConfig {
            name: "test".to_string(),
            authenticator: Some(auth),
            ..ServeConfig::default()
        };
        assert_eq!(cfg.name, "test");
        assert!(cfg.authenticator.is_some());
    }

    // -- Issue D1-002: AsyncServeConfig has extended fields -------------------

    #[test]
    fn test_async_serve_config_default_has_all_fields() {
        // [D1-002] AsyncServeConfig must have the key Python parity fields.
        // Stub fields removed in D9-002 — see `test_serve_config_default_has_all_fields`.
        let cfg = AsyncServeConfig::default();
        assert_eq!(cfg.name, "apcore-mcp");
        assert!(cfg.authenticator.is_none());
        assert!(cfg.require_auth.is_none());
        assert!(cfg.exempt_paths.is_none());
        assert!(cfg.observability.is_none());
    }

    #[test]
    fn test_async_serve_config_with_authenticator() {
        // [D1-002] AsyncServeConfig must accept an authenticator field.
        use crate::mcp::auth::jwt::JWTAuthenticator;
        let auth: std::sync::Arc<dyn crate::mcp::auth::protocol::Authenticator> =
            std::sync::Arc::new(JWTAuthenticator::new(
                "test-secret",
                None,
                None,
                None,
                None,
                None,
                Some(false),
            ));
        let cfg = AsyncServeConfig {
            name: "async-test".to_string(),
            authenticator: Some(auth),
            require_auth: Some(false),
            ..AsyncServeConfig::default()
        };
        assert_eq!(cfg.name, "async-test");
        assert!(cfg.authenticator.is_some());
        assert_eq!(cfg.require_auth, Some(false));
    }

    // ── filter_explorer_tools — F-043 meta-tools hidden from UI ──────────────

    fn make_tool(name: &str) -> Tool {
        Tool {
            output_schema: None,
            name: name.to_string(),
            description: format!("desc-{name}"),
            input_schema: json!({"type": "object"}),
            annotations: None,
            meta: None,
        }
    }

    #[test]
    fn filter_explorer_tools_drops_apcore_meta_prefix() {
        // Mixed input: 3 user tools + 4 reserved meta-tools.
        let tools = vec![
            make_tool("text.echo"),
            make_tool("math.calc"),
            make_tool("__apcore_task_submit"),
            make_tool("__apcore_task_status"),
            make_tool("greeting"),
            make_tool("__apcore_task_cancel"),
            make_tool("__apcore_task_list"),
        ];

        let infos = filter_explorer_tools(&tools);
        let names: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();

        assert_eq!(names, vec!["text.echo", "math.calc", "greeting"]);
        assert!(
            !names.iter().any(|n| n.starts_with("__apcore_")),
            "filter_explorer_tools must hide reserved meta-tools from UI"
        );
    }

    #[test]
    fn filter_explorer_tools_passes_through_user_tools_unchanged() {
        let tools = vec![make_tool("a.b"), make_tool("c.d")];
        let infos = filter_explorer_tools(&tools);
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].name, "a.b");
        assert_eq!(infos[0].description, "desc-a.b");
        assert_eq!(infos[1].name, "c.d");
    }

    #[test]
    fn filter_explorer_tools_carries_annotations() {
        // Without this the explorer's annotation render branch can never
        // fire, so no destructive-tool warning is ever shown for any tool.
        let mut tool = make_tool("cli.cp");
        tool.annotations = Some(crate::mcp::server::types::ToolAnnotations {
            title: None,
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            idempotent_hint: None,
            open_world_hint: None,
        });
        let infos = filter_explorer_tools(&[tool]);
        assert_eq!(
            infos[0]
                .annotations
                .as_ref()
                .and_then(|a| a.get("destructiveHint"))
                .and_then(Value::as_bool),
            Some(true),
            "annotations must reach the explorer: {:?}",
            infos[0].annotations
        );
    }

    #[test]
    fn filter_explorer_tools_only_filters_exact_prefix() {
        // A tool whose name *contains* "__apcore_" but doesn't start with it
        // is a user tool and must NOT be hidden.
        let tools = vec![
            make_tool("user__apcore_thing"),
            make_tool("__apcore_task_submit"),
        ];
        let infos = filter_explorer_tools(&tools);
        let names: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["user__apcore_thing"]);
    }

    // ── Regression tests for Issues 1/5 & 5/5 (Ru-C1, Ru-W4) ─────────────────
    // serve() / async_serve() must forward ServeConfig/AsyncServeConfig fields.

    #[test]
    fn serve_config_require_auth_false_forwarded_to_builder() {
        // [Ru-C1] When ServeConfig.require_auth = Some(false), the resulting
        // APCoreMCPBuilder must have require_auth=false (not the default true).
        // We test via the builder directly since serve() blocks on network I/O.
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let mut builder = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("test-forward")
            .validate_inputs(false);

        // Simulate what the fixed serve() does:
        let require_auth = Some(false);
        if let Some(rq) = require_auth {
            builder = builder.require_auth(rq);
        }

        // The builder's config.require_auth must now be false.
        assert!(
            !builder.config.require_auth,
            "require_auth should be false after forwarding ServeConfig field"
        );
    }

    #[test]
    fn serve_config_require_auth_true_forwarded_to_builder() {
        // [Ru-C1] When ServeConfig.require_auth = Some(true), the built APCoreMCP
        // must have require_auth=true.
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let mut builder = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("test-forward-true")
            .require_auth(false); // start with false
                                  // Simulate forwarding Some(true):
        builder = builder.require_auth(true);

        assert!(
            builder.config.require_auth,
            "require_auth should be true after forwarding ServeConfig field"
        );
    }

    #[test]
    fn serve_config_redact_output_forwarded_to_builder() {
        // [Ru-C1] ServeConfig.redact_output must be forwarded.
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let mut builder = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("test-redact");
        // Default APCoreMCPConfig.redact_output is true; forward false.
        builder = builder.redact_output(false);

        assert!(
            !builder.config.redact_output,
            "redact_output should be false after forwarding"
        );
    }

    #[test]
    fn serve_config_authenticator_arc_forwarded_to_builder() {
        // [Ru-C1] When ServeConfig.authenticator is set, the builder must
        // store it (authenticator_arc must exist and work).
        use crate::mcp::auth::jwt::JWTAuthenticator;
        let auth: Arc<dyn crate::mcp::auth::protocol::Authenticator> = Arc::new(
            JWTAuthenticator::new("secret", None, None, None, None, None, Some(true)),
        );
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let builder = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("test-auth")
            .authenticator_arc(auth);

        assert!(
            builder.authenticator.is_some(),
            "authenticator must be stored after authenticator_arc()"
        );
    }

    #[test]
    fn serve_config_exempt_paths_forwarded_to_builder() {
        // [Ru-C1] ServeConfig.exempt_paths must be forwarded.
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let paths: Vec<String> = vec!["/health".to_string(), "/metrics".to_string()];
        let path_set: std::collections::HashSet<String> = paths.into_iter().collect();
        let builder = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("test-exempt")
            .exempt_paths(path_set.clone());

        assert_eq!(
            builder.config.exempt_paths.as_ref().unwrap(),
            &path_set,
            "exempt_paths must be stored after forwarding"
        );
    }

    #[test]
    fn serve_config_observability_json_extraction() {
        // [D1-001] serve()/async_serve() forward ServeConfig.observability to
        // APCoreMCPBuilder::observability(bool). The placeholder field is JSON;
        // the wiring extracts a bool from `true`/`false` literals or
        // `{ "enabled": bool }` objects, defaulting to true on shape mismatch.
        // This test exercises the extraction logic directly so a mistake here
        // can be caught without spinning up the stdio serve loop.
        fn extract(obs: &serde_json::Value) -> bool {
            obs.as_bool()
                .or_else(|| obs.get("enabled").and_then(|v| v.as_bool()))
                .unwrap_or(true)
        }
        assert!(extract(&serde_json::json!(true)));
        assert!(!extract(&serde_json::json!(false)));
        assert!(extract(&serde_json::json!({"enabled": true})));
        assert!(!extract(&serde_json::json!({"enabled": false})));
        // Unknown shape → default on (presence implies user intent).
        assert!(extract(&serde_json::json!({})));
        assert!(extract(&serde_json::json!("yes")));
    }

    // ── Regression tests for Issues 2/5 & 4/5 (Ru-W1, Ru-W3) ─────────────────
    // approval_handler() must complete without panic (smoke test).

    #[test]
    fn builder_installs_governed_approval_handler() {
        let executor = Arc::new(Executor::new_default(Registry::new()));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(executor))
            .approval_handler(Arc::new(apcore::approval::InMemoryApprovalHandler::new(
                "approved",
            )))
            .build()
            .expect("build with governed approval handler");
        assert!(mcp.executor.governance_state().approval_handler_configured);
    }

    #[test]
    fn builder_approval_store_setter_stores_field() {
        // [A-002] APCoreMCPBuilder::approval_store() must store the store.
        use crate::mcp::approval_store::InMemoryApprovalStore;

        let store = Arc::new(InMemoryApprovalStore::new());
        let builder = APCoreMCP::builder()
            .name("approval-store-test")
            .approval_store(store);

        assert!(
            builder.approval_store.is_some(),
            "approval_store must be stored on the builder"
        );
    }

    #[test]
    fn builder_approval_notify_setter_stores_callback() {
        // [A-002] APCoreMCPBuilder::approval_notify() must store the callback.
        use crate::mcp::approval_store::InMemoryApprovalStore;

        let store = Arc::new(InMemoryApprovalStore::new());
        let builder = APCoreMCP::builder()
            .name("approval-notify-test")
            .approval_store(store)
            .approval_notify(|_id, _module, _args| {});

        assert!(
            builder.approval_notify_callback.is_some(),
            "approval_notify_callback must be stored on the builder"
        );
    }

    #[test]
    fn builder_build_with_approval_store_wires_handler() {
        // [A-002] build() with approval_store must create a StorageBackedApprovalHandler
        // and store it as approval_handler on APCoreMCP.
        use crate::mcp::approval_store::InMemoryApprovalStore;

        let store = Arc::new(InMemoryApprovalStore::new());
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("approval-store-build-test")
            .approval_store(store)
            .build()
            .expect("build with approval_store must succeed");

        assert!(
            mcp.executor.governance_state().approval_handler_configured,
            "approval_handler must be wired from approval_store after build"
        );
    }

    #[test]
    fn builder_build_with_approval_store_and_notify_wires_handler() {
        // [A-002] build() with both approval_store and approval_notify must
        // produce a handler (with notify callback attached).
        use crate::mcp::approval_store::InMemoryApprovalStore;

        let store = Arc::new(InMemoryApprovalStore::new());
        let reg = Registry::new();
        let exec = Arc::new(Executor::new_default(reg));

        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(exec))
            .name("approval-notify-build-test")
            .approval_store(store)
            .approval_notify(|_id, _module, _args| {})
            .build()
            .expect("build with approval_store+notify must succeed");

        assert!(
            mcp.executor.governance_state().approval_handler_configured,
            "approval_handler must be wired when both store and notify are configured"
        );
    }

    // ── host integration #29: interactive approval end to end ────────────────────────────
    //
    // These drive the REAL shipped path: `ApcoreExecutorAdapter` ->
    // `apcore::Executor` -> apcore's own approval gate ->
    // `ElicitationApprovalHandler`. Nothing about the elicitation resolution is
    // stubbed; only the MCP session at the far edge is a mock, standing in for
    // the client that would answer the prompt.

    /// A module marked `requires_approval` that records whether it ran.
    ///
    /// Execution is the assertion that matters: a gate that "approves" without
    /// the body running, or a rejection that lets it run anyway, both show up
    /// here and in neither the status string nor the returned text.
    #[derive(Debug)]
    struct GatedModule {
        executed: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait::async_trait]
    impl Module for GatedModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "deletes something important"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &apcore::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            self.executed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({"deleted": true}))
        }
    }

    /// Stands in for an MCP client that declared elicitation support.
    ///
    /// Records the prompt so the test can prove a real round trip happened
    /// rather than inferring one from an "approved" verdict that a broken
    /// handler could also produce by defaulting open.
    struct RecordingSession {
        prompts: Arc<std::sync::Mutex<Vec<String>>>,
        action: crate::mcp::helpers::ElicitAction,
    }

    #[async_trait::async_trait]
    impl crate::mcp::server::router::SessionHandle for RecordingSession {
        async fn elicit_form(
            &self,
            message: &str,
            requested_schema: &Value,
        ) -> Result<crate::mcp::helpers::ElicitResult, Box<dyn std::error::Error + Send + Sync>>
        {
            assert!(
                requested_schema.get("properties").is_some(),
                "the approval prompt must carry a non-empty schema: {requested_schema}"
            );
            self.prompts
                .lock()
                .expect("prompt sink")
                .push(message.to_string());
            Ok(crate::mcp::helpers::ElicitResult {
                action: self.action.clone(),
                content: None,
            })
        }
    }

    /// Flatten the router's content items into one searchable string.
    fn rendered(content: &[crate::mcp::server::router::ContentItem]) -> String {
        content
            .iter()
            .map(|item| item.data.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Wire the real stack: gated module, real executor, an
    /// `ElicitationApprovalHandler` constructed with `None` exactly as a CLI
    /// entry point must (it never sees a session), and the shipped adapter.
    fn gated_router(
        executed: Arc<std::sync::atomic::AtomicBool>,
    ) -> crate::mcp::server::router::ExecutionRouter {
        let registry = Arc::new(apcore::registry::registry::Registry::default());
        let descriptor = ModuleDescriptor {
            module_id: "demo.gated".to_string(),
            name: None,
            description: "deletes something important".to_string(),
            documentation: None,
            input_schema: json!({"type": "object"}),
            output_schema: json!({"type": "object"}),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: Some(ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            }),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register("demo.gated", Box::new(GatedModule { executed }), descriptor)
            .expect("register gated module");

        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::new(true, Some(64))));
        // The handler is assembled before a session exists and obtains the
        // live elicitation callback from each request.
        governance.approval_handler = Some(Arc::new(
            crate::mcp::adapters::ElicitationApprovalHandler::new(None),
        ));
        let executor = Executor::in_memory_governed(registry, governance);

        let adapter = ApcoreExecutorAdapter {
            inner: Arc::new(executor),
            bound_entry: None,
        };
        crate::mcp::server::router::ExecutionRouter::new(Box::new(adapter), false, None)
    }

    #[tokio::test]
    async fn test_elicitation_approval_prompts_the_client_and_runs_the_module() {
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));

        let extra = crate::mcp::server::router::CallExtra {
            progress_token: None,
            send_notification: None,
            session: Some(Arc::new(RecordingSession {
                prompts: Arc::clone(&prompts),
                action: crate::mcp::helpers::ElicitAction::Accept,
            })),
            identity: None,
            typed_identity: None,
        };

        let (content, is_error, _) = router
            .handle_call_with_extra("demo.gated", &json!({}), Some(extra))
            .await;

        let rendered = rendered(&content);
        assert!(!is_error, "an approved call must succeed, got: {rendered}");
        let recorded = prompts.lock().expect("prompt sink").clone();
        assert_eq!(
            recorded.len(),
            1,
            "the client must have been prompted exactly once: {recorded:?}"
        );
        assert!(
            recorded[0].contains("demo.gated"),
            "the prompt must name the module being approved: {}",
            recorded[0]
        );
        assert!(
            executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must run once approval was granted"
        );
    }

    #[tokio::test]
    async fn test_elicitation_approval_declined_blocks_the_module() {
        // The round trip must be able to say no. Without this, a handler that
        // ignored the response and always approved would pass the accept test.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));

        let extra = crate::mcp::server::router::CallExtra {
            progress_token: None,
            send_notification: None,
            session: Some(Arc::new(RecordingSession {
                prompts: Arc::clone(&prompts),
                action: crate::mcp::helpers::ElicitAction::Decline,
            })),
            identity: None,
            typed_identity: None,
        };

        let (content, is_error, _) = router
            .handle_call_with_extra("demo.gated", &json!({}), Some(extra))
            .await;

        assert!(is_error, "a declined approval must fail the call");
        assert_eq!(
            prompts.lock().expect("prompt sink").len(),
            1,
            "the client must still have been prompted"
        );
        assert!(
            !executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must NOT run when the user declined"
        );
        let rendered = rendered(&content);
        assert!(rendered.contains("[APPROVAL_DENIED]"), "{rendered}");
        assert!(!rendered.contains("decline"));
    }

    #[tokio::test]
    async fn test_no_session_still_rejects_cleanly() {
        // A client that never declared elicitation support gets the
        // fail-closed rejection, unchanged. This is the control that keeps the
        // two tests above honest: if approval had simply stopped being
        // enforced, they would pass and this one would not.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));

        let extra = crate::mcp::server::router::CallExtra {
            progress_token: None,
            send_notification: None,
            session: None,
            identity: None,
            typed_identity: None,
        };

        let (content, is_error, _) = router
            .handle_call_with_extra("demo.gated", &json!({}), Some(extra))
            .await;

        assert!(
            is_error,
            "no elicitation path means the call must be denied"
        );
        assert!(
            !executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must NOT run without approval"
        );
        let rendered = rendered(&content);
        assert!(rendered.contains("[APPROVAL_DENIED]"), "{rendered}");
        assert!(!rendered.contains("No elicitation callback available"));
    }

    // -----------------------------------------------------------------------
    // Reaching elicitation the way a transport does (host integration #29)
    // -----------------------------------------------------------------------

    /// Stands in for the transport's outbound half.
    ///
    /// Records the prompt and answers it as a user would. Answering from
    /// inside `send` keeps the test free of polling without weakening it: the
    /// pending entry is registered before the write, so a reply this prompt
    /// must still find its waiter.
    struct ScriptedSink {
        prompts: Arc<std::sync::Mutex<Vec<String>>>,
        session: std::sync::Mutex<std::sync::Weak<crate::mcp::server::session::McpSession>>,
        action: &'static str,
    }

    impl ScriptedSink {
        fn new(prompts: Arc<std::sync::Mutex<Vec<String>>>, action: &'static str) -> Arc<Self> {
            Arc::new(Self {
                prompts,
                session: std::sync::Mutex::new(std::sync::Weak::new()),
                action,
            })
        }
    }

    #[async_trait::async_trait]
    impl crate::mcp::server::session::OutboundSink for ScriptedSink {
        async fn send(
            &self,
            message: Value,
        ) -> Result<(), crate::mcp::server::session::SessionError> {
            self.prompts.lock().expect("prompt sink").push(
                message["params"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            );
            let session = self.session.lock().expect("session slot").upgrade();
            if let Some(session) = session {
                session.try_take_response(&json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": { "action": self.action },
                }));
            }
            Ok(())
        }
    }

    /// Register a capability-declaring session under `id` on `router`.
    fn register_session(
        router: &crate::mcp::server::router::ExecutionRouter,
        id: &str,
        action: &'static str,
    ) -> Arc<std::sync::Mutex<Vec<String>>> {
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = ScriptedSink::new(Arc::clone(&prompts), action);
        let session = Arc::new(crate::mcp::server::session::McpSession::new(
            id,
            Arc::clone(&sink) as Arc<dyn crate::mcp::server::session::OutboundSink>,
        ));
        *sink.session.lock().expect("session slot") = Arc::downgrade(&session);
        session.set_client_capabilities(json!({ "elicitation": {} }));
        router.session_registry().insert(session);
        prompts
    }

    #[tokio::test]
    async fn test_elicitation_is_reachable_from_a_transport_dispatched_call() {
        // The tests above hand the router a session directly, which only an
        // SDK caller can do. A transport cannot: `handle_call` receives a
        // plain JSON `_meta` and nothing else, and a `Value` cannot carry a
        // trait object — so the session slot was hard-coded `None` and
        // `apcore-mcp serve` could not prompt however well the library half
        // worked. This drives the same shipping stack through that path.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts = register_session(&router, "sess-1", "accept");

        let extra = json!({ "sessionId": "sess-1" });
        let (content, is_error, _) = router
            .handle_call("demo.gated", &json!({}), Some(&extra))
            .await;

        let rendered = rendered(&content);
        assert!(!is_error, "an approved call must succeed, got: {rendered}");
        let recorded = prompts.lock().expect("prompt sink").clone();
        assert_eq!(
            recorded.len(),
            1,
            "the session id alone must be enough to reach the client: {recorded:?}"
        );
        assert!(
            recorded[0].contains("demo.gated"),
            "the prompt must name the module: {}",
            recorded[0]
        );
        assert!(
            executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must run once approval was granted"
        );
    }

    #[tokio::test]
    async fn test_a_transport_dispatched_decline_blocks_the_module() {
        // The accept test alone would pass against a stub that approved
        // everything without reading the answer.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts = register_session(&router, "sess-1", "decline");

        let extra = json!({ "sessionId": "sess-1" });
        let (content, is_error, _) = router
            .handle_call("demo.gated", &json!({}), Some(&extra))
            .await;

        assert!(is_error, "a declined approval must fail the call");
        assert_eq!(prompts.lock().expect("prompt sink").len(), 1);
        assert!(
            !executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must NOT run when the user declined"
        );
        let rendered = rendered(&content);
        assert!(rendered.contains("[APPROVAL_DENIED]"), "{rendered}");
        assert!(!rendered.contains("decline"));
    }

    #[tokio::test]
    async fn test_the_nested_meta_shape_resolves_the_same_session() {
        // `handle_call` sees two extra shapes in practice: the `params._meta`
        // object the transport passes straight through, and an SDK wrapper
        // with `_meta` nested inside. Both must resolve, or elicitation works
        // on one caller and silently does not on the other.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts = register_session(&router, "sess-1", "accept");

        let extra = json!({ "_meta": { "sessionId": "sess-1" } });
        let (_content, is_error, _) = router
            .handle_call("demo.gated", &json!({}), Some(&extra))
            .await;

        assert!(!is_error);
        assert_eq!(prompts.lock().expect("prompt sink").len(), 1);
    }

    #[tokio::test]
    async fn test_a_call_reaches_only_its_own_session() {
        // Two live connections. A prompt raised by one must not be delivered
        // to the other — the same confidentiality property the SSE session
        // isolation work established, now for the server-to-client direction.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        let prompts_a = register_session(&router, "sess-a", "accept");
        let prompts_b = register_session(&router, "sess-b", "accept");

        let extra = json!({ "sessionId": "sess-a" });
        let (_content, is_error, _) = router
            .handle_call("demo.gated", &json!({}), Some(&extra))
            .await;

        assert!(!is_error);
        assert_eq!(prompts_a.lock().expect("prompt sink").len(), 1);
        assert!(
            prompts_b.lock().expect("prompt sink").is_empty(),
            "another connection was prompted for a call it never made"
        );
    }

    #[tokio::test]
    async fn test_an_unknown_session_id_still_rejects_cleanly() {
        // A stale or forged id must fail closed, exactly as no session does.
        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = gated_router(Arc::clone(&executed));
        register_session(&router, "sess-1", "accept");

        let extra = json!({ "sessionId": "no-such-session" });
        let (content, is_error, _) = router
            .handle_call("demo.gated", &json!({}), Some(&extra))
            .await;

        assert!(is_error, "an unresolvable session must not approve a call");
        assert!(
            !executed.load(std::sync::atomic::Ordering::SeqCst),
            "the module body must NOT run"
        );
        let rendered = rendered(&content);
        assert!(rendered.contains("[APPROVAL_DENIED]"), "{rendered}");
        assert!(!rendered.contains("No elicitation callback available"));
    }

    // ── ACL-sourced approval gating, end to end ─────────────────────────────
    //
    // Every other `approval` test in this crate stops at the Config Bus parsing
    // layer — they prove the key is *accepted*, not that it *does* anything.
    // These drive a real `ACL` + real approval handler + real module through
    // `ExecutionRouter::handle_call`, the exact path a `tools/call` takes, and
    // pin the claim this crate's 0.19.0 CHANGELOG makes: "gating the call on a
    // human decision even though the ACL itself allows it".
    //
    // The module's own `requires_approval` annotation is FALSE, so the ACL rule
    // is the only possible source of a requirement; the rule is argument-scoped
    // (`conditions.arguments.has_key`), so the same module is gated or not
    // depending on what the call carries.
    //
    // Cross-language counterparts: `tests/test_acl_approval_gating_e2e.py`
    // (Python) and `tests/acl-approval-gating-e2e.test.ts` (TypeScript).

    /// Approves everything, but records what it was asked about.
    #[cfg(feature = "mcp-host")]
    #[derive(Debug)]
    struct RecordingApprovalHandler {
        seen: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(feature = "mcp-host")]
    #[async_trait::async_trait]
    impl apcore::approval::ApprovalHandler for RecordingApprovalHandler {
        async fn request_approval(
            &self,
            request: &apcore::approval::ApprovalRequest,
        ) -> Result<apcore::approval::ApprovalResult, apcore::errors::ModuleError> {
            self.seen
                .lock()
                .expect("approval sink")
                .push(request.module_id.clone());
            Ok(apcore::approval::ApprovalResult::approved("test"))
        }

        async fn verify_approval(
            &self,
            _credential: &str,
            _binding: &apcore::approval::ApprovalBinding,
            _now_ms: i64,
        ) -> Result<apcore::approval::ApprovalVerification, apcore::errors::ModuleError> {
            Ok(apcore::approval::ApprovalVerification {
                valid: false,
                status: "rejected".into(),
                reason: None,
                approval_correlation_id: None,
            })
        }

        async fn consume_approval(
            &self,
            _credential: &str,
            _binding: &apcore::approval::ApprovalBinding,
            _now_ms: i64,
        ) -> Result<apcore::approval::ApprovalConsumeResult, apcore::errors::ModuleError> {
            Ok(apcore::approval::ApprovalConsumeResult {
                consumed: false,
                status: "rejected".into(),
                reason: None,
                approval_correlation_id: None,
            })
        }
    }

    /// A module that asks for no approval on its own account.
    #[derive(Debug)]
    #[cfg(feature = "mcp-host")]
    struct UngatedDeleteModule;

    #[cfg(feature = "mcp-host")]
    #[async_trait::async_trait]
    impl Module for UngatedDeleteModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"path": {"type": "string"}}})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "deletes a path"
        }
        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &apcore::Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({"deleted": true}))
        }
    }

    /// A real executor whose only approval source is an argument-scoped ACL rule.
    #[cfg(feature = "mcp-host")]
    fn acl_gated_executor(seen: Arc<std::sync::Mutex<Vec<String>>>) -> (Executor, Arc<Registry>) {
        let registry = Arc::new(apcore::registry::registry::Registry::default());
        let descriptor = ModuleDescriptor {
            module_id: "files.delete".to_string(),
            name: None,
            description: "deletes a path".to_string(),
            documentation: None,
            input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            output_schema: json!({"type": "object"}),
            version: "1.0.0".to_string(),
            tags: vec![],
            // Deliberately false: any requirement observed below can only have
            // come from the ACL rule, which is the whole point.
            annotations: Some(ModuleAnnotations {
                requires_approval: false,
                ..Default::default()
            }),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register("files.delete", Box::new(UngatedDeleteModule), descriptor)
            .expect("register module");

        let acl = crate::config::ACL::try_new(
            vec![
                // Narrow rule first (first-match-wins, §6.3): a recursive
                // delete is allowed but must be put to a human.
                {
                    // `ACLRule` is #[non_exhaustive] as of apcore 0.29.0 — a struct
                    // literal no longer compiles from outside that crate.
                    #[allow(unused_mut)]
                    let mut rule = crate::config::ACLRule::new(
                        vec!["*".to_string()],
                        vec!["files.delete".to_string()],
                        "allow",
                    );
                    rule.approval = Some(crate::config::ApprovalRequirement::Required);
                    rule.conditions = Some(json!({"arguments": {"has_key": ["recursive"]}}));
                    rule
                },
                // Broad rule: everything else this caller does is allowed.
                {
                    // `ACLRule` is #[non_exhaustive] as of apcore 0.29.0 — a struct
                    // literal no longer compiles from outside that crate.
                    #[allow(unused_mut)]
                    let mut rule = crate::config::ACLRule::new(
                        vec!["*".to_string()],
                        vec!["*".to_string()],
                        "allow".to_string(),
                    );
                    rule
                },
            ],
            "deny",
            None,
        )
        .expect("ACL should build");

        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::new(true, Some(64))));
        governance.approval_handler = Some(Arc::new(RecordingApprovalHandler { seen }));
        let executor = Executor::new_default(Arc::clone(&registry)).with_governed(governance);
        (executor, registry)
    }

    #[cfg(feature = "mcp-host")]
    fn acl_gated_router(
        seen: Arc<std::sync::Mutex<Vec<String>>>,
    ) -> crate::mcp::server::router::ExecutionRouter {
        let (executor, _) = acl_gated_executor(seen);
        let adapter = ApcoreExecutorAdapter {
            inner: Arc::new(executor),
            bound_entry: None,
        };
        crate::mcp::server::router::ExecutionRouter::new(Box::new(adapter), false, None)
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_acl_approval_rule_gates_a_matching_tools_call() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let router = acl_gated_router(Arc::clone(&seen));

        let (content, is_error, _) = router
            .handle_call(
                "files.delete",
                &json!({"path": "/tmp/x", "recursive": true}),
                None,
            )
            .await;

        assert!(
            !is_error,
            "approved call should succeed: {}",
            rendered(&content)
        );
        assert_eq!(
            seen.lock().expect("approval sink").as_slice(),
            ["files.delete"],
            "a call carrying `recursive` matches the rule's conditions.arguments.has_key \
             and MUST reach the approval handler"
        );
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_acl_approval_rule_does_not_gate_a_non_matching_tools_call() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let router = acl_gated_router(Arc::clone(&seen));

        let (content, is_error, _) = router
            .handle_call("files.delete", &json!({"path": "/tmp/x"}), None)
            .await;

        assert!(
            !is_error,
            "ungated call should succeed: {}",
            rendered(&content)
        );
        assert!(
            seen.lock().expect("approval sink").is_empty(),
            "a call without `recursive` does not match the approval rule and MUST NOT be \
             put to a human — gating it would be the over-refusal §6.1.7 exists to prevent"
        );
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn initialize_advertises_call_approval_preflight() {
        use crate::mcp::server::transport::McpHandler;

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (executor, registry) = acl_gated_executor(Arc::clone(&seen));
        let mut options = crate::ops::RegisterSysModulesOptions::default();
        options
            .initial_config
            .insert("sys_modules.enabled".to_string(), json!(true));
        options.include_control = Some(true);
        crate::ops::register_sys_modules(&registry, options).unwrap();
        let bridge = APCoreMCP::builder()
            .backend(Arc::new(executor))
            .build()
            .unwrap();
        let (server, _, _, init_options, _, _) = bridge.build_server_components().unwrap();
        let handler = ServerHandler::from_server(&server, init_options).unwrap();

        let reply = handler
            .handle_message(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
            .await
            .unwrap();
        let extensions = &reply["result"]["capabilities"]["extensions"];
        assert!(extensions["org.apstack/management"].is_object());
        let preflight = &extensions["org.apstack/approval-preflight"];
        assert_eq!(
            preflight,
            &json!({"toolListApproval": "static", "previewTool": "__apcore_module_preview"})
        );
        let preview_tool = preflight["previewTool"].as_str().unwrap();
        let reply = handler
            .handle_message(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
            .await
            .unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == preview_tool));
        let listed_module = tools
            .iter()
            .find(|tool| tool["name"] == "files.delete")
            .unwrap();
        assert_ne!(listed_module["_meta"]["requiresApproval"], true);

        for (arguments, expected) in [
            (json!({"path": "/tmp/x", "recursive": true}), true),
            (json!({"path": "/tmp/x"}), false),
        ] {
            let reply = handler
                .handle_message(json!({
                    "jsonrpc":"2.0", "id":3, "method":"tools/call",
                    "params": {
                        "name": preview_tool,
                        "arguments": {"module_id": "files.delete", "arguments": arguments},
                    },
                }))
                .await
                .unwrap();
            let result = &reply["result"];
            assert_eq!(result["isError"], false, "{result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            let body: Value = serde_json::from_str(text).unwrap();
            assert_eq!(body["requires_approval"], expected);
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    // ── ACL enforcement on apcore:// management resource reads ──────────────
    //
    // apstack/apcore-mcp#15 claims every `apcore://system.*` read
    // dispatches through `ExecutionRouter::handle_call` — never directly
    // against the registry — so ACL and audit apply identically to
    // `tools/call` and `resources/read`. The resource tests in
    // `server/factory.rs` all drive a stub router, so they prove the read is
    // *routed*; none proves the ACL actually *refuses*. A bypass here would be
    // a management-surface disclosure, so it is asserted directly.

    /// Register the management resources over a real executor whose ACL
    /// carries a single `system.*` rule with `effect`.
    #[cfg(feature = "mcp-host")]
    fn system_resource_server(effect: &str) -> crate::mcp::server::server::MCPServer {
        let registry = Arc::new(apcore::registry::registry::Registry::default());

        crate::ops::register_sys_modules(
            &registry,
            crate::ops::RegisterSysModulesOptions {
                include_control: Some(true),
                ..Default::default()
            },
        )
        .expect("Kit ops should register its catalog");

        let executor = governed_executor(
            Executor::new_default(Arc::clone(&registry)),
            crate::config::ACL::try_new(
                vec![{
                    // `ACLRule` is #[non_exhaustive] as of apcore 0.29.0 — a struct
                    // literal no longer compiles from outside that crate.
                    #[allow(unused_mut)]
                    let mut rule = crate::config::ACLRule::new(
                        vec!["*".to_string()],
                        vec!["system.*".to_string()],
                        effect.to_string(),
                    );
                    rule
                }],
                "deny",
                None,
            )
            .expect("ACL should build"),
        );

        let adapter = ApcoreExecutorAdapter {
            inner: Arc::new(executor),
            bound_entry: None,
        };
        let router = Arc::new(crate::mcp::server::router::ExecutionRouter::new(
            Box::new(adapter),
            false,
            None,
        ));

        let factory = MCPServerFactory::new();
        let mut server = factory
            .create_server("acl-resource-read-test", "1.0.0")
            .expect("create_server");
        factory.register_resource_handlers(&mut server, &registry, router);
        server
    }

    /// Control: an ACL that permits `system.*` lets the read through.
    ///
    /// Without this, the denial test below would pass just as happily against
    /// an adapter that never served the resource at all.
    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_acl_allows_management_resource_read() {
        let server = system_resource_server("allow");
        let result = server
            .read_resource("apcore://system.health.summary".to_string())
            .expect("read_resource handler registered")
            .await;

        assert!(
            result.is_ok(),
            "an allowed caller must reach the management resource: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    #[cfg(feature = "mcp-host")]
    async fn test_acl_denial_blocks_management_resource_read() {
        let server = system_resource_server("deny");
        let result = server
            .read_resource("apcore://system.health.summary".to_string())
            .expect("read_resource handler registered")
            .await;

        assert!(
            result.is_err(),
            "an ACL that denies system.* MUST refuse the resource read — reading a \
             management resource must not bypass the gate a tools/call passes"
        );
    }
}

#[cfg(test)]
#[path = "input_contract_tests.rs"]
mod input_contract_tests;

surface_message_loggers!(log_warn => warn, log_info => info);

#[cfg(test)]
mod review_fix_tests {
    use super::*;
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::ModuleDescriptor;
    use async_trait::async_trait;
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[derive(Debug)]
    struct EchoModule;

    #[async_trait]
    impl Module for EchoModule {
        fn description(&self) -> &str {
            "echo"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(
            &self,
            inputs: Value,
            _ctx: &apcore::Context<Value>,
        ) -> Result<Value, apcore::ModuleError> {
            Ok(inputs)
        }
    }

    fn echo_registry() -> Registry {
        let registry = Registry::new();
        let descriptor = ModuleDescriptor {
            module_id: "demo.echo".into(),
            name: None,
            description: "echo".into(),
            documentation: None,
            input_schema: json!({"type": "object"}),
            output_schema: json!({"type": "object"}),
            version: "1.0.0".into(),
            tags: vec![],
            annotations: Some(ModuleAnnotations::default()),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register_internal("demo.echo", Box::new(EchoModule), descriptor)
            .unwrap();
        registry
    }

    fn jwt() -> crate::mcp::JWTAuthenticator {
        crate::mcp::JWTAuthenticator::new("mcp-review-secret", None, None, None, None, None, None)
    }

    #[cfg(feature = "mcp-host")]
    #[test]
    fn mcp_startup_rejects_every_declared_retired_key_form() {
        use crate::config::Config;
        let cases = [
            (
                "mcp.pipeline",
                json!({"mcp": {"pipeline": {"strategy": "standard"}}}),
            ),
            ("mcp.pipeline", json!({"mcp": {"pipeline": null}})),
            ("pipeline", json!({"pipeline": []})),
            ("pipeline", json!({"pipeline": null})),
            ("middleware", json!({"middleware": [{"type": "retry"}]})),
            ("middleware", json!({"middleware": []})),
            (
                "mcp.middleware",
                json!({"mcp": {"middleware": [{"type": "retry"}]}}),
            ),
            ("mcp.middleware", json!({"mcp": {"middleware": []}})),
            ("mcp.middleware", json!({"mcp": {"middleware": null}})),
        ];
        for (key, value) in cases {
            let config = Config::from_value(value);
            let err = match APCoreMCP::builder()
                .backend(Arc::new(echo_registry()))
                .build_with_pipeline_config(Some(&config))
            {
                Ok(_) => panic!("declared retired key '{key}' must fail MCP startup"),
                Err(err) => err,
            };
            let message = err.to_string();
            assert!(message.contains("CONFIG_INVALID"), "{key}: {message}");
            assert!(message.contains(key), "{key}: {message}");
        }
        // Undeclared namespace defaults do not block startup.
        let config = Config::from_value(json!({"mcp": {"port": 9000}}));
        APCoreMCP::builder()
            .backend(Arc::new(echo_registry()))
            .build_with_pipeline_config(Some(&config))
            .expect("undeclared defaults must not block startup");
    }

    #[tokio::test]
    async fn network_serving_rejects_audit_disabled_prebuilt_executor() {
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::StaticAllowlistAuthorizer::new([(
            Some("@external".to_string()),
            "demo.echo".to_string(),
        )])));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        governance.audit_disabled = true;
        let executor = Arc::new(Executor::in_memory_governed(echo_registry(), governance));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(executor))
            .authenticator(jwt())
            .require_auth(true)
            .build()
            .unwrap();
        let err = mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .expect_err("audit-disabled prebuilt executor must be rejected for network serving");
        assert!(err.to_string().contains("governed Executor"), "{err}");
    }

    #[tokio::test]
    async fn registry_backend_without_audit_sink_is_rejected_for_network_serving() {
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::StaticAllowlistAuthorizer::new([(
            Some("@external".to_string()),
            "demo.echo".to_string(),
        )])));
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(echo_registry()))
            .governance(governance)
            .authenticator(jwt())
            .require_auth(true)
            .build()
            .unwrap();
        let err = mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .expect_err("sink-less registry backend must not serve remotely");
        assert!(err.to_string().contains("governed Executor"), "{err}");
    }

    fn permissive_governance() -> apcore::GovernedConfig {
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        governance
    }

    #[tokio::test]
    async fn http_serving_rejects_permissive_prebuilt_executor() {
        let executor = Arc::new(Executor::in_memory_governed(
            echo_registry(),
            permissive_governance(),
        ));
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(executor))
            .authenticator(jwt())
            .require_auth(true)
            .build()
            .unwrap();
        let err = mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .expect_err("permissive prebuilt executor must be rejected over HTTP");
        assert!(err.to_string().contains("governed Executor"), "{err}");
    }

    #[tokio::test]
    async fn remote_gateway_stdio_rejects_permissive_prebuilt_executor() {
        let executor = Arc::new(Executor::in_memory_governed(
            echo_registry(),
            permissive_governance(),
        ));
        let mut mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(executor))
            .authenticator(jwt())
            .build()
            .unwrap();
        mcp.config.transport = "stdio".into();
        mcp.config.remote_gateway = true;
        let err = mcp
            .serve_with_options_async(ServeOptions::default())
            .await
            .expect_err("remote gateway stdio must reject a permissive prebuilt executor");
        assert!(err.to_string().contains("governed Executor"), "{err}");
    }

    #[test]
    fn host_approval_handler_takes_precedence_over_approval_store() {
        use crate::mcp::approval_store::InMemoryApprovalStore;
        let executor = Arc::new(Executor::in_memory_governed(
            echo_registry(),
            apcore::GovernedConfig::default(),
        ));
        let host: Arc<dyn apcore::ApprovalHandler> =
            Arc::new(apcore::approval::InMemoryApprovalHandler::new("approved"));
        let store = Arc::new(InMemoryApprovalStore::new());
        let mcp = APCoreMCP::builder()
            .backend(BackendSource::Executor(executor))
            .approval_handler(Arc::clone(&host))
            .approval_store(store)
            .build()
            .expect("host handler plus store must be accepted");
        let installed = mcp
            .executor()
            .governed_config()
            .and_then(|governed| governed.approval_handler.as_ref())
            .expect("approval handler installed");
        assert!(Arc::ptr_eq(installed, &host), "host handler must win");
        assert!(mcp.approval_store.is_some(), "store retained for polling");
    }

    #[test]
    fn registry_backend_without_sink_disables_audit_instead_of_installing_a_ring() {
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(echo_registry()))
            .build()
            .unwrap();
        let governed = mcp.executor().governed_config().unwrap();
        assert!(governed.audit_sink.is_none());
        assert!(governed.audit_disabled);
    }

    #[tokio::test]
    async fn async_serve_router_drop_aborts_approval_sweep_task() {
        use crate::mcp::approval_store::{
            ApprovalRecord, ApprovalStore, ApprovalVerifier, StoreResult,
        };

        static SWEEP_DROPPED: AtomicBool = AtomicBool::new(false);
        static SWEEP_STARTED: AtomicBool = AtomicBool::new(false);

        struct DropFlag;
        impl Drop for DropFlag {
            fn drop(&mut self) {
                SWEEP_DROPPED.store(true, Ordering::SeqCst);
            }
        }

        #[derive(Debug)]
        struct SweepStore;

        #[async_trait]
        impl ApprovalStore for SweepStore {
            fn supports_scoped_approval(&self) -> bool {
                true
            }
            fn supports_governed_approval(&self) -> bool {
                true
            }
            async fn save_pending(
                &self,
                _approval_id: &str,
                _module_id: &str,
                _arguments: &Value,
            ) -> StoreResult<()> {
                Ok(())
            }
            async fn get_result(&self, _approval_id: &str) -> StoreResult<Option<ApprovalRecord>> {
                Ok(None)
            }
            async fn resolve(
                &self,
                _approval_id: &str,
                _approved: bool,
                _reason: Option<String>,
            ) -> StoreResult<bool> {
                Ok(false)
            }
            async fn save_governed_pending(
                &self,
                _audit_id: &str,
                _verifier: &ApprovalVerifier,
                _binding: &apcore::ApprovalBinding,
                _principal: Option<&crate::mcp::approval_store::ApprovalPrincipal>,
                _authority_key: Option<&str>,
            ) -> StoreResult<()> {
                Ok(())
            }
            fn start_sweep(&self) -> Option<tokio::task::JoinHandle<()>> {
                SWEEP_DROPPED.store(false, Ordering::SeqCst);
                SWEEP_STARTED.store(false, Ordering::SeqCst);
                Some(tokio::spawn(async move {
                    let _flag = DropFlag;
                    SWEEP_STARTED.store(true, Ordering::SeqCst);
                    std::future::pending::<()>().await;
                }))
            }
        }

        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(Arc::new(apcore::StaticAllowlistAuthorizer::new([(
            Some("@external".to_string()),
            "demo.echo".to_string(),
        )])));
        governance.audit_sink = Some(Arc::new(apcore::InMemoryAuditSink::default()));
        let mcp = APCoreMCP::builder()
            .backend(Arc::new(echo_registry()))
            .governance(governance)
            .authenticator(jwt())
            .require_auth(true)
            .approval_store(Arc::new(SweepStore))
            .build()
            .unwrap();
        let router = mcp
            .async_serve(AsyncServeOptions::default())
            .await
            .expect("router builds");
        for _ in 0..100 {
            if SWEEP_STARTED.load(Ordering::SeqCst) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(SWEEP_STARTED.load(Ordering::SeqCst), "sweep task started");
        assert!(!SWEEP_DROPPED.load(Ordering::SeqCst));
        drop(router);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            SWEEP_DROPPED.load(Ordering::SeqCst),
            "dropping the returned Router must abort the approval sweep task"
        );
    }
}
