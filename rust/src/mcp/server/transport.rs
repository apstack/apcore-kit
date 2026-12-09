//! TransportManager — manages MCP transport lifecycle (stdio, HTTP, SSE).
//!
//! Also exposes Prometheus metrics for observability.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use apcore::CancelToken;
use axum::extract::Request;
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::Router;
use hyper::StatusCode;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use tokio_stream::wrappers::LinesStream;

use crate::mcp::auth::middleware::AUTH_IDENTITY;
use crate::mcp::server::session::{McpSession, OutboundSink, SessionError, SessionRegistry};

tokio::task_local! {
    /// Wire-level parent of the router's APCore invocation token.
    pub(super) static WIRE_CALL_CANCEL: CancelToken;
}

/// Active JSON-RPC tool calls, owned by one transport session.
#[derive(Clone, Default)]
struct DirectRequests(Arc<Mutex<HashMap<String, Arc<DirectCancellation>>>>);

#[derive(Default)]
struct DirectCancellation {
    token: CancelToken,
    wake: tokio::sync::Notify,
}

impl DirectCancellation {
    fn cancel(&self) {
        self.token.cancel();
        self.wake.notify_one();
    }

    async fn cancelled(&self) {
        if !self.token.is_cancelled() {
            self.wake.notified().await;
        }
    }
}

struct DirectRequestGuard {
    requests: DirectRequests,
    id: String,
    cancellation: Arc<DirectCancellation>,
}

impl Drop for DirectRequestGuard {
    fn drop(&mut self) {
        self.requests
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

impl DirectRequests {
    async fn dispatch(&self, handler: &dyn McpHandler, message: Value) -> Option<Value> {
        let registration = self.register(&message);
        self.dispatch_registered(handler, message, registration, None)
            .await
    }

    // Registration happens on receipt, before waiting for a dispatch slot.
    fn register(&self, message: &Value) -> Result<Option<DirectRequestGuard>, Value> {
        if message["method"] != "tools/call" || message["jsonrpc"] != "2.0" {
            return Ok(None);
        }
        let Some(id) = request_key(&message["id"]) else {
            return Ok(None);
        };
        let cancellation = Arc::new(DirectCancellation::default());
        let mut requests = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if requests.contains_key(&id) {
            return Err(serde_json::json!({
                "jsonrpc": "2.0", "id": message["id"],
                "error": {"code": -32600, "message": "Duplicate in-flight request ID"}
            }));
        }
        requests.insert(id.clone(), Arc::clone(&cancellation));
        Ok(Some(DirectRequestGuard {
            requests: self.clone(),
            id,
            cancellation,
        }))
    }

    async fn dispatch_registered(
        &self,
        handler: &dyn McpHandler,
        message: Value,
        registration: Result<Option<DirectRequestGuard>, Value>,
        slots: Option<Arc<tokio::sync::Semaphore>>,
    ) -> Option<Value> {
        if message["jsonrpc"] == "2.0" && is_cancel_notification(&message) {
            let id = request_key(&message["params"]["requestId"])?;
            let requests = self.0.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(token) = requests.get(&id) {
                token.cancel();
                return None;
            }
        }
        let guard = match registration {
            Ok(guard) => guard,
            Err(response) => return Some(response),
        };
        let _permit = match (slots, &guard) {
            (Some(slots), Some(guard)) => {
                tokio::select! {
                    biased;
                    _ = guard.cancellation.cancelled() => return None,
                    permit = slots.acquire_owned() => Some(permit.ok()?),
                }
            }
            (Some(slots), None) if !is_cancel_notification(&message) => {
                Some(slots.acquire_owned().await.ok()?)
            }
            _ => None,
        };
        let Some(guard) = guard else {
            return handler.handle_message(message).await;
        };
        if guard.cancellation.token.is_cancelled() {
            return None;
        }
        let response = WIRE_CALL_CANCEL
            .scope(
                guard.cancellation.token.clone(),
                handler.handle_message(message),
            )
            .await;
        // The client's cancellation owns this request, even if the module
        // had already prepared a late success response.
        if guard.cancellation.token.is_cancelled() {
            None
        } else {
            response
        }
    }
}

fn request_key(id: &Value) -> Option<String> {
    (id.is_string() || id.is_i64() || id.is_u64()).then(|| id.to_string())
}

fn is_cancel_notification(message: &Value) -> bool {
    message["method"] == "notifications/cancelled" && message.get("id").is_none()
}

// ---------------------------------------------------------------------------
// Task 1: TransportError
// ---------------------------------------------------------------------------

/// Unified error type for all transport failure modes.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("invalid host: {0}")]
    InvalidHost(String),

    #[error("port must be between 1 and 65535, got {0}")]
    InvalidPort(u16),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to bind to {host}:{port}: {source}")]
    Bind {
        host: String,
        port: u16,
        source: hyper::Error,
    },

    #[error("server error: {0}")]
    Server(String),
}

// ---------------------------------------------------------------------------
// MetricsExporter trait
// ---------------------------------------------------------------------------

/// Trait for exporting server metrics.
pub trait MetricsExporter: Send + Sync {
    /// Export metrics in Prometheus text format.
    fn export_prometheus(&self) -> String;
}

/// Blanket adapter: a shared apcore [`MetricsCollector`] already exposes a
/// `export_prometheus()` method, so wrap it directly as a `MetricsExporter`.
impl MetricsExporter for apcore::MetricsCollector {
    fn export_prometheus(&self) -> String {
        apcore::MetricsCollector::export_prometheus(self)
    }
}

/// Trait for exporting usage summaries at the `/usage` endpoint.
pub trait UsageExporter: Send + Sync {
    /// Return a JSON summary of module usage (per-module plus per-caller
    /// breakdown) suitable for JSON serialisation at `/usage`.
    fn export_json(&self) -> Value;
}

impl UsageExporter for apcore::UsageCollector {
    fn export_json(&self) -> Value {
        let summaries = self.get_all_summaries();
        serde_json::json!({
            "modules": summaries
                .iter()
                .map(|s| serde_json::json!({
                    "module_id": s.module_id,
                    "call_count": s.call_count,
                    "error_count": s.error_count,
                    "avg_latency_ms": s.avg_latency_ms,
                    "unique_callers": s.unique_callers,
                    "trend": s.trend,
                }))
                .collect::<Vec<_>>()
        })
    }
}

// ---------------------------------------------------------------------------
// McpHandler trait
// ---------------------------------------------------------------------------

/// Trait for handling MCP JSON-RPC messages.
///
/// The transport layer delegates incoming messages to an `McpHandler`
/// implementation, which processes them and optionally returns a response.
/// Notifications (no `id` field) return `None`.
#[async_trait::async_trait]
pub trait McpHandler: Send + Sync {
    /// Handle an incoming JSON-RPC message.
    ///
    /// Returns `Some(response)` for requests, `None` for notifications.
    async fn handle_message(&self, message: Value) -> Option<Value>;

    /// Whether this handler validates and consumes MCP continuation state.
    fn supports_multi_round(&self) -> bool {
        false
    }

    /// Metadata for SDK-backed discovery on Streamable HTTP. Custom handlers
    /// may supply their own metadata without changing their legacy dispatch.
    fn initialization_options(&self) -> Option<super::types::InitializationOptions> {
        None
    }

    /// The registry of live sessions this handler answers through, when it
    /// supports server-initiated requests such as `elicitation/create`.
    ///
    /// A transport registers each connection here so a tool call dispatched
    /// from that connection can address it back. Returning `None` — the
    /// default — means the handler has no server-to-client half, and the
    /// transport skips session bookkeeping entirely.
    fn session_registry(&self) -> Option<Arc<crate::mcp::server::session::SessionRegistry>> {
        None
    }
}

// ---------------------------------------------------------------------------
// HttpAuthConfig
// ---------------------------------------------------------------------------

/// Authentication configuration for HTTP transports.
#[derive(Default, Clone)]
pub struct HttpAuthConfig {
    /// Optional authenticator. When `None`, no auth middleware is applied.
    pub authenticator: Option<Arc<dyn crate::mcp::auth::protocol::Authenticator>>,
    /// Whether unauthenticated requests are rejected (`true`) or allowed (`false`).
    pub require_auth: bool,
    /// Explorer URL prefix for GET-only exemption (browsing exempt, POST requires auth).
    pub explorer_prefix: Option<String>,
    /// User-configured paths that bypass authentication entirely.
    pub exempt_paths: Option<std::collections::HashSet<String>>,
}

impl std::fmt::Debug for HttpAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpAuthConfig")
            .field("authenticator", &self.authenticator.as_ref().map(|_| "..."))
            .field("require_auth", &self.require_auth)
            .field("explorer_prefix", &self.explorer_prefix)
            .field("exempt_paths", &self.exempt_paths)
            .finish()
    }
}

/// Apply [`AuthMiddlewareLayer`] to a router based on [`HttpAuthConfig`].
///
/// Returns the router unchanged if no authenticator is configured.
/// Validates that `exempt_paths` entries start with `/`.
pub(crate) fn apply_auth_layer(app: Router, auth_config: HttpAuthConfig) -> Router {
    let Some(auth) = auth_config.authenticator else {
        return app;
    };

    use crate::mcp::auth::middleware::AuthMiddlewareLayer;

    // Explorer browsing (GET) is exempt; execution (POST) requires auth.
    let mut get_prefixes = Vec::new();
    if let Some(prefix) = auth_config.explorer_prefix {
        get_prefixes.push(prefix.clone());
        get_prefixes.push(format!("{prefix}/"));
    }

    let mut layer = AuthMiddlewareLayer::new(auth)
        .require_auth(auth_config.require_auth)
        .exempt_get_prefixes(get_prefixes);

    // Forward user-configured exempt paths (normalize missing leading /).
    if let Some(paths) = auth_config.exempt_paths {
        let normalized: std::collections::HashSet<String> = paths
            .into_iter()
            .map(|p| {
                if p.starts_with('/') {
                    p
                } else {
                    log_warn(format_args!(
                        "exempt_paths entry '{}' missing leading '/', auto-prepending",
                        p
                    ));
                    format!("/{p}")
                }
            })
            .collect();
        layer = layer.exempt_paths(normalized);
    }

    log_info(format_args!(
        "Authentication enabled (require_auth={})",
        auth_config.require_auth
    ));

    app.layer(layer)
}

// ---------------------------------------------------------------------------
// Task 2: TransportManager struct
// ---------------------------------------------------------------------------

/// [`OutboundSink`] for the stdio transport.
///
/// stdout is owned exclusively by the read/dispatch loop, so a session cannot
/// write to it directly. Requests are queued here instead and the loop drains
/// them, which is also what keeps two concurrent writes from interleaving
/// halfway through a JSON line.
struct StdioSink {
    outbound: tokio::sync::mpsc::Sender<Value>,
}

#[async_trait::async_trait]
impl OutboundSink for StdioSink {
    async fn send(&self, message: Value) -> Result<(), SessionError> {
        self.outbound
            .send(message)
            .await
            .map_err(|_| SessionError::Send("stdio transport closed".to_string()))
    }
}

/// RAII deregistration for the stdio transport's single session.
///
/// stdio has no disconnect event to hang teardown off, and
/// `run_stdio_with_io` can leave through a read or write error as well as
/// through EOF. `Drop` covers all of them, and the unwind path besides.
struct StdioSessionGuard {
    session_id: String,
    registry: Option<Arc<SessionRegistry>>,
    /// Cancel handler cloned from the manager.
    ///
    /// [A-D-TR-2] The guard needs cancellation, not the whole manager, so it
    /// holds the handler rather than an `Arc<TransportManager>` — this keeps
    /// `run_stdio`'s `&self` signature intact.
    #[allow(clippy::type_complexity)]
    cancel_handler: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl Drop for StdioSessionGuard {
    fn drop(&mut self) {
        if let Some(ref registry) = self.registry {
            registry.remove(&self.session_id);
        }
        // [A-D-TR-2] Cancel the session's async tasks on teardown, as
        // `SseSessionGuard::drop` already does. The
        // `set_async_task_bridge` / `set_cancel_handler` Contract says the
        // manager cancels a session's tasks on transport teardown and does not
        // restrict that to network transports; Python honours it on stdio too,
        // so stdio tasks used to leak past client exit on Rust only.
        // Registry removal comes first, matching the SSE ordering: a tool call
        // blocked on an elicitation is woken by the closed session rather than
        // waiting out its timeout.
        if let Some(ref cancel) = self.cancel_handler {
            cancel(&self.session_id);
        }
    }
}

/// Manages the transport layer for the MCP server.
pub struct TransportManager {
    start_time: tokio::time::Instant,
    module_count: usize,
    metrics_exporter: Option<Arc<dyn MetricsExporter>>,
    usage_exporter: Option<Arc<dyn UsageExporter>>,
    /// Optional session teardown handler for background tasks.
    /// In-flight tool calls use the session's `DirectRequests` instead.
    #[allow(clippy::type_complexity)]
    cancel_handler: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl TransportManager {
    /// Create a new transport manager with an optional metrics exporter.
    pub fn new(metrics_exporter: Option<Arc<dyn MetricsExporter>>) -> Self {
        Self {
            start_time: tokio::time::Instant::now(),
            module_count: 0,
            metrics_exporter,
            usage_exporter: None,
            cancel_handler: None,
        }
    }

    /// Install an optional usage exporter (surfaced at `/usage`).
    pub fn set_usage_exporter(&mut self, exporter: Option<Arc<dyn UsageExporter>>) {
        self.usage_exporter = exporter;
    }

    /// Install a handler invoked with the session ID on transport teardown.
    /// The handler typically calls [`AsyncTaskBridge::cancel_session_tasks`].
    #[allow(clippy::type_complexity)]
    pub fn set_cancel_handler(&mut self, handler: Option<Arc<dyn Fn(&str) + Send + Sync>>) {
        self.cancel_handler = handler;
    }

    /// Invoke the session teardown handler with the given session ID.
    /// No-op when no handler is installed.
    pub fn notify_cancel(&self, session_id: &str) {
        if let Some(h) = &self.cancel_handler {
            h(session_id);
        }
    }

    /// Set the number of registered modules (for metrics).
    pub fn set_module_count(&mut self, count: usize) {
        self.module_count = count;
    }

    /// Get the current module count.
    pub fn module_count(&self) -> usize {
        self.module_count
    }

    /// Validate host and port parameters.
    fn validate_host_port(host: &str, port: u16) -> Result<(), TransportError> {
        if host.is_empty() {
            return Err(TransportError::InvalidHost(host.to_string()));
        }
        if port == 0 {
            return Err(TransportError::InvalidPort(port));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Task 3: Health & Metrics
    // -----------------------------------------------------------------------

    /// Build the health check response payload.
    fn build_health_response(&self) -> HealthResponse {
        HealthResponse {
            status: "ok",
            uptime_seconds: self.start_time.elapsed().as_secs_f64(),
            module_count: self.module_count,
        }
    }

    /// Build the metrics response.
    ///
    /// Returns `Ok(body)` with Prometheus text when an exporter is configured,
    /// or `Err(())` when no exporter is available (caller should return 404).
    fn build_metrics_response(&self) -> Result<String, ()> {
        match &self.metrics_exporter {
            Some(exporter) => Ok(exporter.export_prometheus()),
            None => Err(()),
        }
    }

    /// Build the usage response.
    ///
    /// Returns `Ok(body)` with JSON when a usage exporter is configured,
    /// or `Err(())` otherwise.
    fn build_usage_response(&self) -> Result<Value, ()> {
        match &self.usage_exporter {
            Some(exporter) => Ok(exporter.export_json()),
            None => Err(()),
        }
    }

    /// Build an axum [`Router`] with `/health`, `/metrics`, and `/usage` GET routes.
    ///
    /// The returned router uses `Arc<TransportManager>` as shared state.
    /// `/usage` returns 404 when no `UsageExporter` is configured.
    pub fn health_metrics_router(self: &Arc<Self>) -> Router {
        let tm = Arc::clone(self);
        Router::new()
            .route("/health", get(health_handler))
            .route("/metrics", get(metrics_handler))
            .route("/usage", get(usage_handler))
            .with_state(tm)
    }

    // -----------------------------------------------------------------------
    // Task 4: stdio transport
    // -----------------------------------------------------------------------

    /// Run the MCP server over stdio transport (blocks until EOF on stdin).
    ///
    /// Reads line-delimited JSON-RPC from stdin and writes responses to stdout.
    pub async fn run_stdio(&self, handler: &dyn McpHandler) -> Result<(), TransportError> {
        crate::mcp::stdio::scope(true, async {
            let (writer, claim) = crate::mcp::stdio::protocol_writer()?;
            log_info(format_args!("Starting stdio transport"));
            self.run_stdio_with_io(
                tokio::io::stdin(),
                crate::mcp::stdio::ProtocolWriter::new(writer, claim),
                handler,
            )
            .await
        })
        .await?
    }

    /// Testable core of `run_stdio` — reads from any `AsyncRead`, writes to any `AsyncWrite`.
    ///
    /// Each line is parsed as JSON. Valid messages are dispatched to `handler`.
    /// If the handler returns `Some(response)`, it is written as a JSON line to the writer.
    /// Invalid JSON lines are logged and skipped. EOF drains work already in
    /// flight, then returns cleanly.
    ///
    /// # Why dispatch is concurrent
    ///
    /// This loop used to await `handle_message` inline, which made stdio
    /// strictly serial: nothing was read while a call ran. That is fatal for
    /// elicitation, not merely slow. A tool call that asks the client a
    /// question blocks until the answer arrives — and the answer arrives on
    /// stdin, which the loop is not reading because it is blocked on the call.
    /// The deadlock is total and self-inflicted, and it is why `apcore-mcp
    /// serve` (stdio by default) could not prompt even once the router knew
    /// how (apexe#29).
    ///
    /// Handlers therefore run in a [`FuturesUnordered`] that is polled
    /// alongside the reader, matching what the SSE transport already does. All
    /// three arms share this one task, so `writer` stays exclusively owned and
    /// needs no lock, and neither `R` nor `W` gains a `Send + 'static` bound.
    /// Responses may now be written in an order other than the one the client
    /// sent — JSON-RPC correlates by `id`, and SSE has behaved this way since
    /// concurrent dispatch landed there.
    ///
    /// Lines are pulled through [`LinesStream`] rather than `read_line`
    /// because the read shares a `select!` with the other two arms:
    /// `read_line` is not cancellation-safe and would lose a partially read
    /// line whenever another arm won the race, whereas `Lines` keeps that
    /// state in the stream where an unfinished poll cannot drop it.
    ///
    /// [`FuturesUnordered`]: futures::stream::FuturesUnordered
    /// [`LinesStream`]: tokio_stream::wrappers::LinesStream
    pub async fn run_stdio_with_io<R, W>(
        &self,
        reader: R,
        mut writer: W,
        handler: &dyn McpHandler,
    ) -> Result<(), TransportError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        use super::stateless::{StdioMode, StdioRequest};
        use futures::stream::{FuturesUnordered, StreamExt};

        // stdio carries exactly one connection, but it still needs an id: it
        // is what `stamp_session_id` publishes, what the router looks a
        // session up by, and what binds async tasks to this run. A uuid
        // rather than a constant so two servers in one process cannot collide.
        let session_id = uuid::Uuid::new_v4().to_string();
        let session_registry = handler.session_registry();

        // Server-initiated messages are funnelled through a channel instead of
        // being written directly: `writer` is owned by this task, and the
        // session hands its requests to whichever arm of the `select!` below
        // is free to write them.
        let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel::<Value>(256);
        let mut mcp_session = session_registry.as_ref().map(|registry| {
            let session = Arc::new(McpSession::new(
                session_id.clone(),
                Arc::new(StdioSink {
                    outbound: outbound_tx,
                }),
            ));
            registry.insert(Arc::clone(&session));
            session
        });
        // Deregisters on every exit path, including the `?` on a read or
        // write error, and wakes anything still waiting on an answer.
        let mut session_guard = Some(StdioSessionGuard {
            session_id: session_id.clone(),
            registry: session_registry.clone(),
            cancel_handler: self.cancel_handler.clone(),
        });

        let mut lines = LinesStream::new(BufReader::new(reader).lines());
        let requests = DirectRequests::default();
        let mut inflight = FuturesUnordered::new();
        let mut eof = false;
        let mut mode = StdioMode::default();

        loop {
            tokio::select! {
                line = lines.next(), if !eof => {
                    match line {
                        None => {
                            log_info(format_args!("stdio: EOF reached, draining in-flight calls"));
                            eof = true;
                            // Nothing further can arrive, so an outstanding
                            // elicitation will never be answered. Fail it now
                            // rather than hold the drain open for its timeout.
                            if let Some(ref session) = mcp_session {
                                session.close();
                            }
                        }
                        Some(Err(e)) => return Err(e.into()),
                        Some(Ok(line)) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let mut message: Value = match serde_json::from_str(trimmed) {
                                Ok(v) => v,
                                Err(e) => {
                                    log_warn(format_args!("stdio: invalid JSON, skipping: {}", e));
                                    continue;
                                }
                            };
                            // An answer to a server-initiated request completes
                            // its waiter and goes no further; the handler would
                            // see a message with no `method` and reject it.
                            if let Some(ref session) = mcp_session {
                                if session.try_take_response(&message) {
                                    continue;
                                }
                            }
                            let request = mode.route(&mut message, handler);
                            if mode == StdioMode::Stateless && session_guard.is_some() {
                                // Modern requests have no live session to which a
                                // server-initiated message or task can attach.
                                drop(session_guard.take());
                                mcp_session = None;
                                while outbound_rx.try_recv().is_ok() {}
                            }
                            let complete = match request {
                                StdioRequest::Legacy => {
                                    stamp_session_id(&mut message, &session_id);
                                    false
                                }
                                StdioRequest::Dispatch { complete } => complete,
                                StdioRequest::Reply(response) => {
                                    Self::write_stdio_message(&mut writer, &response).await?;
                                    continue;
                                }
                                StdioRequest::Ignore => continue,
                            };
                            let modern = mode == StdioMode::Stateless;
                            let requests = &requests;
                            inflight.push(async move {
                                let mut response = crate::mcp::multi_round::MODERN_MCP_REQUEST
                                    .scope(modern, requests.dispatch(handler, message))
                                    .await?;
                                if complete {
                                    if let Some(result) = response["result"].as_object_mut() {
                                        result.entry("resultType").or_insert_with(|| {
                                            serde_json::json!(rmcp::model::ResultType::COMPLETE)
                                        });
                                    }
                                }
                                Some(response)
                            });
                        }
                    }
                }
                Some(response) = inflight.next(), if !inflight.is_empty() => {
                    // Fast streamed calls can enqueue progress without ever
                    // yielding. Write already queued notifications before the
                    // completed reply, even when this arm wins the select.
                    for _ in 0..outbound_rx.len() {
                        if let Ok(outgoing) = outbound_rx.try_recv() {
                            Self::write_stdio_message(&mut writer, &outgoing).await?;
                        }
                    }
                    if let Some(response) = response {
                        Self::write_stdio_message(&mut writer, &response).await?;
                    }
                }
                Some(outgoing) = outbound_rx.recv() => {
                    Self::write_stdio_message(&mut writer, &outgoing).await?;
                }
            }

            if eof && inflight.is_empty() && outbound_rx.is_empty() {
                return Ok(());
            }
        }
    }

    /// Write one JSON-RPC message as a line, then flush.
    async fn write_stdio_message<W>(writer: &mut W, message: &Value) -> Result<(), TransportError>
    where
        W: AsyncWrite + Unpin,
    {
        let mut bytes =
            serde_json::to_vec(message).map_err(|e| TransportError::Server(e.to_string()))?;
        bytes.push(b'\n');
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Task 5: streamable-HTTP transport
    // -----------------------------------------------------------------------

    /// Build an axum [`Router`] for the streamable-HTTP transport.
    ///
    /// Includes `/health`, `/metrics`, and `/mcp` endpoints.
    /// The `/mcp` endpoint handles POST (JSON-RPC request/response),
    /// GET (per-connection SSE server→client stream, see
    /// [`streamable_http_get_handler`]), and DELETE (session termination).
    /// Extra routes are merged into the router if provided.
    pub fn build_streamable_http_app(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        extra_routes: Option<Router>,
    ) -> Router {
        let modern = Arc::clone(&handler);
        let mcp_state = StreamableHttpState {
            handler,
            unscoped_id: uuid::Uuid::new_v4().to_string(),
            sessions: Default::default(),
        };

        let mcp_router = Router::new()
            .route(
                "/",
                post(streamable_http_post_handler)
                    .get(streamable_http_get_handler)
                    .delete(streamable_http_delete_handler),
            )
            .route_layer(axum::middleware::from_fn_with_state(
                modern,
                super::stateless::dispatch,
            ))
            .with_state(mcp_state);

        let mut app = self.health_metrics_router().nest("/mcp", mcp_router);

        if let Some(extra) = extra_routes {
            app = app.merge(extra);
        }

        // Axum's nest() does not match trailing slashes.  Add a fallback
        // redirect so that e.g. /explorer/ redirects to /explorer.
        app = app.fallback(trailing_slash_redirect);

        app
    }

    /// Run the MCP server over streamable-HTTP transport.
    ///
    /// Binds to the given host and port and serves until shutdown.
    pub async fn run_streamable_http(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        host: &str,
        port: u16,
        extra_routes: Option<Router>,
    ) -> Result<(), TransportError> {
        self.run_streamable_http_with_auth(
            handler,
            host,
            port,
            extra_routes,
            HttpAuthConfig::default(),
        )
        .await
    }

    /// Run the MCP server over streamable-HTTP transport with optional authentication.
    ///
    /// When `auth_config.authenticator` is provided, requests are authenticated
    /// via [`AuthMiddlewareLayer`](crate::mcp::auth::middleware::AuthMiddlewareLayer)
    /// which handles exempt paths, GET-only exemptions, `require_auth` flag,
    /// and identity propagation via task-local.
    pub async fn run_streamable_http_with_auth(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        host: &str,
        port: u16,
        extra_routes: Option<Router>,
        auth_config: HttpAuthConfig,
    ) -> Result<(), TransportError> {
        Self::validate_host_port(host, port)?;
        log_info(format_args!(
            "Starting streamable-http transport on {}:{}",
            host, port
        ));

        let app = self.build_streamable_http_app(handler, extra_routes);
        let app = apply_auth_layer(app, auth_config);

        let addr: std::net::SocketAddr = format!("{}:{}", host, port)
            .parse()
            .map_err(|_| TransportError::InvalidHost(host.to_string()))?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(listener, app)
            .await
            .map_err(TransportError::Io)?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Task 6: SSE transport (deprecated)
    // -----------------------------------------------------------------------

    /// Build an axum [`Router`] for the SSE transport.
    ///
    /// Includes `/health`, `/metrics`, `/sse` (GET), and `/messages/` (POST).
    ///
    /// Each `GET /sse` opens an independent session: it is assigned a fresh
    /// session id, gets its own inbound queue, and receives only the responses
    /// to messages posted to `/messages/?sessionId=<its own id>`. Sessions are
    /// removed from the registry when the client disconnects. Mirrors the
    /// TypeScript SDK's `runSse`, which keys one `SSEServerTransport` per
    /// session id, and the Python SDK's `SseServerTransport.connect_sse`.
    #[deprecated(note = "SSE transport is deprecated. Use streamable-HTTP instead.")]
    pub fn build_sse_app(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        extra_routes: Option<Router>,
    ) -> Router {
        #[allow(deprecated)]
        self.build_sse_app_parts(handler, extra_routes).0
    }

    /// Build the SSE router and hand back the live-session registry alongside
    /// it.
    ///
    /// Deregistration is otherwise unobservable from outside: a leaked entry
    /// still answers `400` once its inbound receiver is dropped, so status
    /// codes alone cannot tell a removed session from a leaked one. Tests
    /// assert on the registry directly.
    #[deprecated(note = "SSE transport is deprecated. Use streamable-HTTP instead.")]
    fn build_sse_app_parts(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        extra_routes: Option<Router>,
    ) -> (Router, SseSessions) {
        let sse_state = SseState {
            handler,
            sessions: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            manager: Arc::clone(self),
        };
        let sessions = Arc::clone(&sse_state.sessions);

        let sse_router = Router::new()
            .route("/sse", get(sse_stream_handler))
            .route("/messages/", post(sse_messages_handler))
            .with_state(sse_state);

        let mut app = self.health_metrics_router().merge(sse_router);

        if let Some(extra) = extra_routes {
            app = app.merge(extra);
        }

        (app, sessions)
    }

    /// Run the MCP server over SSE transport (deprecated).
    ///
    /// Mounts `/sse` (GET) for the event stream and `/messages/` (POST) for
    /// client-to-server messages. Logs a deprecation warning at startup.
    #[deprecated(note = "SSE transport is deprecated. Use streamable-HTTP instead.")]
    pub async fn run_sse(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        host: &str,
        port: u16,
        extra_routes: Option<Router>,
    ) -> Result<(), TransportError> {
        #[allow(deprecated)]
        self.run_sse_with_auth(handler, host, port, extra_routes, HttpAuthConfig::default())
            .await
    }

    /// Run the MCP server over SSE transport with optional authentication (deprecated).
    #[deprecated(note = "SSE transport is deprecated. Use streamable-HTTP instead.")]
    pub async fn run_sse_with_auth(
        self: &Arc<Self>,
        handler: Arc<dyn McpHandler>,
        host: &str,
        port: u16,
        extra_routes: Option<Router>,
        auth_config: HttpAuthConfig,
    ) -> Result<(), TransportError> {
        Self::validate_host_port(host, port)?;
        log_info(format_args!("Starting sse transport on {}:{}", host, port));
        log_warn(format_args!(
            "SSE transport is deprecated. Use Streamable HTTP instead."
        ));

        #[allow(deprecated)]
        let app = self.build_sse_app(handler, extra_routes);

        let app = apply_auth_layer(app, auth_config);

        let addr: std::net::SocketAddr = format!("{}:{}", host, port)
            .parse()
            .map_err(|_| TransportError::InvalidHost(host.to_string()))?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(listener, app)
            .await
            .map_err(TransportError::Io)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Health response struct
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct HealthResponse {
    status: &'static str,
    uptime_seconds: f64,
    module_count: usize,
}

// ---------------------------------------------------------------------------
// Axum handlers
// ---------------------------------------------------------------------------

async fn health_handler(
    axum::extract::State(tm): axum::extract::State<Arc<TransportManager>>,
) -> axum::Json<HealthResponse> {
    axum::Json(tm.build_health_response())
}

async fn metrics_handler(
    axum::extract::State(tm): axum::extract::State<Arc<TransportManager>>,
) -> axum::response::Response {
    match tm.build_metrics_response() {
        Ok(body) => (
            StatusCode::OK,
            [("content-type", "text/plain; version=0.0.4; charset=utf-8")],
            body,
        )
            .into_response(),
        Err(()) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn usage_handler(
    axum::extract::State(tm): axum::extract::State<Arc<TransportManager>>,
) -> axum::response::Response {
    match tm.build_usage_response() {
        Ok(body) => (StatusCode::OK, axum::Json(body)).into_response(),
        Err(()) => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---------------------------------------------------------------------------
// Streamable-HTTP state & handlers
// ---------------------------------------------------------------------------

/// Streamable HTTP keeps cancellation scopes independent from the live
/// server-to-client connections used for elicitation. Legacy clients without
/// an initialized session can still make ordinary stateless requests.
#[derive(Clone)]
struct StreamableHttpState {
    handler: Arc<dyn McpHandler>,
    unscoped_id: String,
    sessions: Arc<Mutex<VecDeque<HttpSession>>>,
}

#[derive(Clone)]
struct HttpSession {
    id: String,
    owner: Option<SessionOwner>,
    requests: DirectRequests,
}

#[derive(Clone, PartialEq, Eq)]
enum SessionOwner {
    Legacy {
        identity_type: String,
        id: String,
    },
    Scoped {
        owner_key: String,
        authority_key: String,
    },
}

fn request_identity() -> Option<apcore::Identity> {
    AUTH_IDENTITY.try_with(Clone::clone).ok().flatten()
}

fn session_owner(identity: Option<&apcore::Identity>) -> Option<SessionOwner> {
    identity.map(|identity| {
        identity
            .owner_key()
            .zip(identity.authority_key())
            .map(|(owner_key, authority_key)| SessionOwner::Scoped {
                owner_key,
                authority_key,
            })
            .unwrap_or_else(|| SessionOwner::Legacy {
                identity_type: identity.identity_type().to_owned(),
                id: identity.id().to_owned(),
            })
    })
}

fn http_session_owner() -> Option<SessionOwner> {
    session_owner(request_identity().as_ref())
}

impl StreamableHttpState {
    fn session(&self, headers: &axum::http::HeaderMap) -> Result<Option<HttpSession>, StatusCode> {
        let Some(header) = headers.get("mcp-session-id") else {
            return Ok(None);
        };
        let id = header.to_str().map_err(|_| StatusCode::NOT_FOUND)?;
        if id == self.unscoped_id {
            return Ok(None);
        }
        let owner = http_session_owner();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let index = sessions
            .iter()
            .position(|session| session.id == id && session.owner == owner)
            .ok_or(StatusCode::NOT_FOUND)?;
        let session = sessions.remove(index).ok_or(StatusCode::NOT_FOUND)?;
        sessions.push_back(session.clone());
        Ok(Some(session))
    }

    fn create_session(&self) -> Option<String> {
        const MAX_HTTP_SESSIONS: usize = 1024;
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if sessions.len() == MAX_HTTP_SESSIONS {
            // Retire the least recently used session with no active dispatch.
            let idle = sessions
                .iter()
                .position(|session| Arc::strong_count(&session.requests.0) == 1)?;
            sessions.remove(idle);
        }
        let id = uuid::Uuid::new_v4().to_string();
        sessions.push_back(HttpSession {
            id: id.clone(),
            owner: http_session_owner(),
            requests: DirectRequests::default(),
        });
        Some(id)
    }
}

#[derive(Debug, thiserror::Error)]
enum HttpProtocolError {
    #[error("Unsupported MCP-Protocol-Version")]
    UnsupportedVersion,
}

impl IntoResponse for HttpProtocolError {
    fn into_response(self) -> axum::response::Response {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"error":self.to_string()})),
        )
            .into_response()
    }
}

/// Validate a protocol header consistently on every MCP HTTP method.
fn http_protocol_version(headers: &axum::http::HeaderMap) -> Result<&str, HttpProtocolError> {
    let version = match headers.get("mcp-protocol-version") {
        None => "2025-03-26",
        Some(value) => value.to_str().unwrap_or_default(),
    };
    if !matches!(version, "2024-11-05" | "2025-03-26" | "2025-06-18") {
        return Err(HttpProtocolError::UnsupportedVersion);
    }
    Ok(version)
}

/// POST /mcp — accept a JSON-RPC request and return a JSON-RPC response.
async fn streamable_http_post_handler(
    axum::extract::State(state): axum::extract::State<StreamableHttpState>,
    headers: axum::http::HeaderMap,
    axum::Json(mut body): axum::Json<Value>,
) -> axum::response::Response {
    let version = match http_protocol_version(&headers) {
        Ok(version) => version,
        Err(error) => return error.into_response(),
    };
    stamp_stateless_protocol(&mut body, version);
    let session = match state.session(&headers) {
        Ok(session) => session,
        Err(status) => return status.into_response(),
    };
    let mut session_id = session
        .as_ref()
        .map(|session| session.id.clone())
        .unwrap_or_else(|| state.unscoped_id.clone());
    let initialize = body["method"] == "initialize";
    let response = match session {
        Some(session) => {
            session
                .requests
                .dispatch(state.handler.as_ref(), body)
                .await
        }
        None => state.handler.handle_message(body).await,
    };
    match response {
        Some(response) => {
            if initialize && response.get("result").is_some() {
                let Some(id) = state.create_session() else {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                };
                session_id = id;
            }
            (
                StatusCode::OK,
                [
                    ("content-type", "application/json"),
                    ("mcp-session-id", session_id.as_str()),
                ],
                serde_json::to_string(&response).unwrap_or_default(),
            )
                .into_response()
        }
        None => (
            StatusCode::ACCEPTED,
            [("mcp-session-id", session_id.as_str())],
        )
            .into_response(),
    }
}

/// GET /mcp — per-connection SSE streaming endpoint.
///
/// [L-2] Opens a long-lived server→client Server-Sent Events stream for the
/// session (MCP Streamable HTTP transport). The stream first emits the
/// `endpoint` event carrying the session-scoped POST URL, then holds the
/// connection open with periodic keep-alive comments until the client
/// disconnects. Each GET gets its own independent stream — the previous
/// placeholder emitted one event and closed the connection immediately, which
/// prevented clients from receiving any server-initiated messages.
async fn streamable_http_get_handler(
    axum::extract::State(state): axum::extract::State<StreamableHttpState>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    if let Err(error) = http_protocol_version(&headers) {
        return error.into_response();
    }
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::time::Duration;

    let session_id = match state.session(&headers) {
        Ok(Some(session)) => session.id,
        Ok(None) => state.unscoped_id,
        Err(status) => return status.into_response(),
    };

    // Per-connection channel: the first item is the `endpoint` event; the
    // stream then stays open. axum's `KeepAlive` injects SSE comment frames so
    // intermediaries do not close an otherwise-idle connection. When the client
    // disconnects, axum drops the response future and the spawned task's send
    // attempts fail, tearing the per-connection task down.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(16);
    tokio::spawn(async move {
        // Advertise the session-scoped POST endpoint (MCP `endpoint` event).
        let endpoint = Event::default()
            .event("endpoint")
            .data(format!("/mcp?sessionId={session_id}"));
        if tx.send(Ok(endpoint)).await.is_err() {
            return;
        }
        // Hold the stream open. The KeepAlive layer below handles liveness;
        // this loop simply keeps the sender alive until the receiver (client)
        // goes away, at which point `closed()` resolves and the task exits.
        tx.closed().await;
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

/// DELETE /mcp — session termination.
async fn streamable_http_delete_handler(
    axum::extract::State(state): axum::extract::State<StreamableHttpState>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    if let Err(error) = http_protocol_version(&headers) {
        return error.into_response();
    }
    match state.session(&headers) {
        Ok(Some(session)) => {
            let mut sessions = state
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            sessions.retain(|stored| stored.id != session.id);
            for token in session
                .requests
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .values()
            {
                token.cancel();
            }
        }
        Ok(None) => {}
        Err(status) => return status.into_response(),
    }
    StatusCode::OK.into_response()
}

// ---------------------------------------------------------------------------
// SSE transport state & handlers (deprecated)
// ---------------------------------------------------------------------------

struct SseInbound {
    message: Value,
    identity: Option<apcore::Identity>,
}

struct SseSession {
    owner: Option<SessionOwner>,
    sender: tokio::sync::mpsc::Sender<SseInbound>,
}

/// Each live SSE session belongs to its authenticated stream owner.
type SseSessionMap = std::collections::HashMap<String, SseSession>;
type SseSessions = Arc<std::sync::Mutex<SseSessionMap>>;

fn lock_sessions(sessions: &SseSessions) -> std::sync::MutexGuard<'_, SseSessionMap> {
    sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// RAII teardown for one SSE session: deregisters it and fires the transport's
/// cancellation handler when the consumer task ends, however it ends.
///
/// The teardown used to be two statements after the dispatch loop, which a
/// panic inside `McpHandler::handle_message` unwound straight past — leaking
/// the registry entry for the lifetime of the process and skipping [TM-4]
/// cancellation for every task the session had launched. Python brackets the
/// same work in `try`/`finally` (`_scoped_session`); `Drop` is the Rust
/// equivalent, and the family spec requires RAII for resource cleanup.
struct SseSessionGuard {
    session_id: String,
    sessions: SseSessions,
    manager: Arc<TransportManager>,
    /// Server-to-client half, when the handler has one. Deregistered here as
    /// well so a disconnect fails the connection's outstanding elicitations
    /// immediately instead of leaving each to run out its own timeout.
    session_registry: Option<Arc<SessionRegistry>>,
}

impl SseSessionGuard {
    /// Register `session_id` against its inbound queue and return the guard
    /// that will remove it again. Registration happens before the consumer
    /// task starts so the advertised endpoint URL is usable immediately.
    fn register(
        session_id: String,
        sessions: SseSessions,
        manager: Arc<TransportManager>,
        inbound_tx: tokio::sync::mpsc::Sender<SseInbound>,
        session_registry: Option<Arc<SessionRegistry>>,
    ) -> Self {
        lock_sessions(&sessions).insert(
            session_id.clone(),
            SseSession {
                owner: http_session_owner(),
                sender: inbound_tx,
            },
        );
        Self {
            session_id,
            sessions,
            manager,
            session_registry,
        }
    }
}

impl Drop for SseSessionGuard {
    fn drop(&mut self) {
        lock_sessions(&self.sessions).remove(&self.session_id);
        // Before cancellation, so a tool call blocked on an elicitation is
        // woken by the closed session rather than waiting out its timeout.
        if let Some(ref registry) = self.session_registry {
            registry.remove(&self.session_id);
        }
        // [TM-4] Cancel any async tasks bound to the disconnecting session,
        // matching the TypeScript `transport.onclose` handler. The id matches
        // because every dispatched message was stamped with it — see
        // [`stamp_session_id`].
        self.manager.notify_cancel(&self.session_id);
        tracing::debug!(session_id = %self.session_id, "sse session closed");
    }
}

/// [`OutboundSink`] over one SSE connection's event channel.
///
/// The channel is the same one the dispatch loop writes responses to, so a
/// server-initiated request travels the client's existing stream rather than
/// needing a second one. Cloning the sender is what keeps the session's writes
/// bound to this connection and no other.
struct SseSink {
    events: tokio::sync::mpsc::Sender<Result<axum::response::sse::Event, Infallible>>,
}

#[async_trait::async_trait]
impl OutboundSink for SseSink {
    async fn send(&self, message: Value) -> Result<(), SessionError> {
        let data =
            serde_json::to_string(&message).map_err(|e| SessionError::Send(e.to_string()))?;
        self.events
            .send(Ok(axum::response::sse::Event::default()
                .event("message")
                .data(data)))
            .await
            .map_err(|_| SessionError::Send("sse stream closed".to_string()))
    }
}

/// Shared state for the SSE transport.
///
/// The registry is the only shared piece; every connection owns its own inbound
/// queue and its own outbound event stream, so one client can never observe
/// another client's responses.
#[derive(Clone)]
struct SseState {
    handler: Arc<dyn McpHandler>,
    sessions: SseSessions,
    manager: Arc<TransportManager>,
}

/// How many messages one SSE session may have in a handler at the same time.
///
/// Dispatch is concurrent so a cheap request cannot be stuck behind an
/// expensive one, but unbounded spawning would let a single connection turn
/// its 256-message inbound queue into 256 simultaneous handler invocations.
/// Messages past the limit stay queued; the inbound channel's own capacity
/// applies backpressure to `POST /messages/` beyond that.
const MAX_CONCURRENT_SESSION_DISPATCHES: usize = 16;

/// Query parameters accepted by `POST /messages/`.
#[derive(serde::Deserialize)]
struct SseMessageQuery {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

/// Write the transport-minted session id onto an inbound client message as
/// `params._meta.sessionId`.
///
/// This is the Rust counterpart of the TypeScript SDK's `extra.sessionId`
/// (supplied by `SSEServerTransport`) and of the Python SDK's
/// `transport_session_var` ContextVar, which `_scoped_session` sets around the
/// server run. The transport-owned ID keys [`AsyncTaskBridge::session_tasks`]
/// during submission and teardown. Always overwrite client-supplied metadata
/// so one connection cannot register tasks to another connection's session.
///
/// Requests with absent `params` receive an empty object so list operations
/// retain connection-scoped protocol negotiation. Malformed non-object params
/// are left untouched for the handler to reject.
fn stamp_session_id(message: &mut Value, session_id: &str) {
    let Some(object) = message.as_object_mut() else {
        return;
    };
    let Some(params) = object
        .entry("params")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    else {
        return;
    };
    match params.get_mut("_meta") {
        // Preserve sibling keys such as `progressToken`.
        Some(Value::Object(meta)) => {
            meta.remove("mcpProtocolVersion");
            meta.insert(
                "sessionId".to_string(),
                Value::String(session_id.to_string()),
            );
        }
        // Absent, or present but not an object — replace it wholesale so a
        // non-object `_meta` cannot shadow the id we are about to publish.
        _ => {
            params.insert(
                "_meta".to_string(),
                serde_json::json!({ "sessionId": session_id }),
            );
        }
    }
}

/// Carry a transport-validated version and clear an untrusted session identity.
pub(super) fn stamp_stateless_protocol(message: &mut Value, version: &str) {
    let Some(object) = message.as_object_mut() else {
        return;
    };
    let Some(params) = object
        .entry("params")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    else {
        return;
    };
    if !params.get("_meta").is_some_and(Value::is_object) {
        params.insert("_meta".into(), serde_json::json!({}));
    }
    if let Some(meta) = params["_meta"].as_object_mut() {
        meta.remove("sessionId");
        if let Some(nested) = meta.get_mut("_meta").and_then(Value::as_object_mut) {
            nested.remove("sessionId");
        }
        meta.insert("mcpProtocolVersion".into(), serde_json::json!(version));
    }
}

/// GET /sse — open a session-scoped server-sent event stream.
///
/// Emits the MCP `endpoint` event carrying this session's POST URL, then
/// streams the responses to messages posted for this session and nothing else.
/// A keep-alive comment is sent periodically so the stream is never silent and
/// intermediaries do not close an idle connection. Every dispatched message is
/// stamped with this connection's session id (see [`stamp_session_id`]) so
/// tasks submitted over it are bound to it and can be cancelled on disconnect.
/// Messages are dispatched concurrently, up to
/// [`MAX_CONCURRENT_SESSION_DISPATCHES`], so responses may arrive in an order
/// other than the one the client posted in — JSON-RPC correlates by `id`.
/// When the client disconnects the session is removed from the registry and its
/// consumer task exits, so no zombie consumer is left behind to swallow a later
/// message. Removal is [`SseSessionGuard`]'s `Drop`, so it survives a panic in
/// the handler as well as an ordinary exit.
async fn sse_stream_handler(
    axum::extract::State(state): axum::extract::State<SseState>,
) -> axum::response::Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::time::Duration;

    let session_id = uuid::Uuid::new_v4().to_string();

    // Inbound: messages posted to /messages/?sessionId=<this session>.
    let (inbound_tx, mut inbound_rx) = tokio::sync::mpsc::channel::<SseInbound>(256);
    // Outbound: the SSE frames this connection — and only this one — receives.
    let (event_tx, event_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);

    // Server-to-client half. Registered before the consumer task starts so a
    // tool call dispatched from this connection can address it back for
    // `elicitation/create` — the lookup key is the same session id the
    // dispatch loop stamps onto every inbound message.
    let session_registry = state.handler.session_registry();
    let mcp_session = session_registry.as_ref().map(|registry| {
        let session = Arc::new(McpSession::new(
            session_id.clone(),
            Arc::new(SseSink {
                events: event_tx.clone(),
            }),
        ));
        registry.insert(Arc::clone(&session));
        session
    });

    // Moved into the consumer task below: whichever way that task ends —
    // client disconnect, channel close, or a panic in the handler — dropping
    // the guard deregisters the session and fires the cancellation handler.
    let guard = SseSessionGuard::register(
        session_id.clone(),
        state.sessions.clone(),
        state.manager.clone(),
        inbound_tx,
        session_registry,
    );

    let handler = state.handler.clone();
    let owned_session_id = session_id.clone();
    let requests = DirectRequests::default();
    let dispatch_slots = Arc::new(tokio::sync::Semaphore::new(
        MAX_CONCURRENT_SESSION_DISPATCHES,
    ));

    tokio::spawn(async move {
        let _session_guard = guard;
        let endpoint = Event::default()
            .event("endpoint")
            .data(format!("/messages/?sessionId={owned_session_id}"));
        if event_tx.send(Ok(endpoint)).await.is_ok() {
            loop {
                tokio::select! {
                    // The client went away: axum dropped the response body and
                    // with it the receiving half of the event channel.
                    _ = event_tx.closed() => break,
                    inbound = inbound_rx.recv() => {
                        let Some(SseInbound { mut message, identity }) = inbound else { break };
                        // An answer to a server-initiated request is not a
                        // request. It has to complete its waiter here; the
                        // handler would see a message with no `method` and
                        // reject it as -32600, and the elicitation would hang
                        // until its timeout.
                        if let Some(ref session) = mcp_session {
                            if session.try_take_response(&message) {
                                continue;
                            }
                        }
                        stamp_session_id(&mut message, &owned_session_id);
                        // Dispatch off the receive loop. Awaiting the handler
                        // here made the session strictly serial: a pipelined
                        // `ping` sat behind a 30-second `tools/call`, and so
                        // did disconnect detection, which delayed TM-4
                        // cancellation by the same 30 seconds. TypeScript
                        // dispatches concurrently.
                        let handler = Arc::clone(&handler);
                        let event_tx = event_tx.clone();
                        let slots = Arc::clone(&dispatch_slots);
                        let requests = requests.clone();
                        let registration = requests.register(&message);
                        tokio::spawn(async move {
                            let response = AUTH_IDENTITY.scope(
                                identity,
                                requests.dispatch_registered(handler.as_ref(), message, registration, Some(slots)),
                            ).await;
                            if let Some(response) = response {
                                let data = serde_json::to_string(&response).unwrap_or_default();
                                let event = Event::default().event("message").data(data);
                                let _ = event_tx.send(Ok(event)).await;
                            }
                        });
                    }
                }
            }
        }
        // Stop accepting before deregistering. A POST that cloned this
        // session's sender while it was still registered has not necessarily
        // run its `send` yet; closing the receiver first makes that send fail
        // — and the POST answer 400 — instead of queueing a message onto a
        // consumer that has already stopped. See `sse_messages_handler` for
        // the window this cannot close.
        inbound_rx.close();
        drop(_session_guard);
    });

    tracing::debug!(session_id = %session_id, "sse session opened");
    Sse::new(tokio_stream::wrappers::ReceiverStream::new(event_rx))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

/// POST /messages/?sessionId=... — accept a client-to-server JSON-RPC message.
///
/// The `sessionId` query parameter names the SSE stream that will receive the
/// response; it is the value advertised by that stream's `endpoint` event.
/// Returns 202 Accepted once queued, or 400 when the session is missing or
/// unknown — a message with nowhere to go must not be silently absorbed.
///
/// The two rejection bodies are deliberately distinct. `unknown session` means
/// the registry had no entry; `session closed` means the entry was there but
/// its stream went away between lookup and send. Collapsing them into one
/// string makes a registry leak untestable, because a leaked entry keeps
/// answering 400 through the second branch.
///
/// # What 202 does and does not promise
///
/// 202 means the message was queued to a session that was registered and
/// still consuming at lookup time. It is not a promise of execution. Lookup
/// and send cannot be made atomic with the consumer's teardown without holding
/// the registry lock across `send().await`, which would let one slow session
/// block every other session's POSTs. The consumer therefore closes its
/// receiver as its first teardown step, which collapses the window to a
/// message that lands in the queue in the instant between the consumer leaving
/// its dispatch loop and that close. Such a message is dropped after a 202.
///
/// The exposure is bounded to the disconnecting client's own last message: its
/// stream is already gone, so there was nowhere to deliver the response
/// either. The case is logged at `debug` rather than left silent.
async fn sse_messages_handler(
    axum::extract::State(state): axum::extract::State<SseState>,
    axum::extract::Query(query): axum::extract::Query<SseMessageQuery>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    let Some(session_id) = query.session_id else {
        tracing::debug!("rejected sse message: no sessionId query parameter");
        return (
            StatusCode::BAD_REQUEST,
            "missing sessionId query parameter; use the URL from the endpoint event",
        )
            .into_response();
    };

    let identity = request_identity();
    let owner = session_owner(identity.as_ref());
    let sender = lock_sessions(&state.sessions)
        .get(&session_id)
        // The long-lived stream receives tool results and carries elicitation replies.
        .filter(|session| session.owner == owner)
        .map(|session| session.sender.clone());
    let Some(sender) = sender else {
        tracing::debug!(session_id = %session_id, "rejected sse message: unknown session");
        return (StatusCode::BAD_REQUEST, "unknown session").into_response();
    };

    match sender
        .send(SseInbound {
            message: body,
            identity,
        })
        .await
    {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        // The stream closed between lookup and send.
        Err(_) => {
            tracing::debug!(session_id = %session_id, "rejected sse message: session closed mid-send");
            (StatusCode::BAD_REQUEST, "session closed").into_response()
        }
    }
}

/// Fallback handler that strips a trailing slash and redirects.
///
/// Axum's `nest("/prefix", ...)` matches `/prefix` but not `/prefix/`.
/// This fallback redirects `/prefix/` → `/prefix` so both work.
/// Non-trailing-slash paths that don't match any route get a 404.
async fn trailing_slash_redirect(req: Request) -> axum::response::Response {
    let path = req.uri().path();
    if path.len() > 1 && path.ends_with('/') {
        let trimmed = path.trim_end_matches('/');
        Redirect::permanent(trimmed).into_response()
    } else {
        axum::http::StatusCode::NOT_FOUND.into_response()
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests;

surface_message_loggers!(log_warn => warn, log_info => info);
