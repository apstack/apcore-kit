//! APCoreA2A — central orchestrator and builder.

#[cfg(feature = "a2a-host")]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

use apcore::registry::registry::Registry;
use apcore::{Executor, GovernedConfig};
use axum::Router;

use crate::a2a::adapters::agent_card::AgentCard;
use crate::a2a::adapters::parts::PartConverter;
use crate::a2a::adapters::schema::SchemaConverter;
use crate::a2a::artifacts::ArtifactLinkPolicy;
use crate::a2a::auth::protocol::Authenticator;
use crate::a2a::server::executor::ApCoreAgentExecutor;
use crate::a2a::server::factory::{A2AServerFactory, CreateOptions};
use crate::a2a::PushNotificationPolicy;
#[cfg(feature = "a2a-host")]
use crate::toolkit::DefaultDiscoverer;

#[derive(Debug, Error)]
pub enum APCoreA2AError {
    #[error("no modules found in registry")]
    EmptyRegistry,
    #[error("server error: {0}")]
    Server(String),
    /// A misconfiguration detected before the server can start — a missing
    /// `prefix` in a mixed deployment, an unresolvable spec location, a document
    /// that is not OpenAPI 3.0.x/3.1.x, no usable base URL, or a derived module
    /// ID colliding with one already in the registry. Distinct from
    /// [`Self::Server`] because none of these are runtime failures: the operator
    /// changes a config key and starts again.
    #[error("configuration error: {0}")]
    Config(String),
}

pub enum BackendSource {
    #[cfg(feature = "a2a-host")]
    ExtensionsDir(PathBuf),
    Registry(Arc<Registry>),
    Executor(Arc<Executor>),
    BoundEntry(Arc<apcore::entry::BoundEntry>),
    /// An OpenAPI 3.0/3.1 document: every operation becomes an A2A Skill,
    /// proxied over HTTP to the API that published the document, with no apcore
    /// project on the other end (feature F-12).
    ///
    /// `spec` is a URL or a filesystem path, resolved per FR-OAS-004 — see
    /// [`crate::a2a::openapi_backend::resolve_spec_location`].
    ///
    /// `options` is boxed: it is by far the widest thing this enum carries (a
    /// dozen configuration fields and three hook slots), and inlining it would
    /// make every `BackendSource` — including the three that hold a single
    /// pointer — that size.
    #[cfg(feature = "openapi")]
    OpenApi {
        spec: String,
        options: Box<crate::a2a::openapi_backend::OpenAPIBackendOptions>,
    },
}

#[cfg(feature = "a2a-host")]
impl From<&str> for BackendSource {
    fn from(s: &str) -> Self {
        BackendSource::ExtensionsDir(PathBuf::from(s))
    }
}

#[cfg(feature = "a2a-host")]
impl From<PathBuf> for BackendSource {
    fn from(p: PathBuf) -> Self {
        BackendSource::ExtensionsDir(p)
    }
}

/// An authenticator supplied by the host. Its implementation and credentials
/// are omitted from the configuration's debug output.
#[derive(Clone)]
pub struct HostAuthenticator(Arc<dyn Authenticator>);

impl HostAuthenticator {
    pub fn new(authenticator: Arc<dyn Authenticator>) -> Self {
        Self(authenticator)
    }
}

impl std::fmt::Debug for HostAuthenticator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostAuthenticator")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct APCoreA2AConfig {
    pub name: String,
    pub description: String,
    pub version: String,
    /// Bind host. Separate from [`url`](Self::url), which is what the Agent Card
    /// publishes: those differ whenever a proxy, a container port mapping or a
    /// public hostname is involved, which is the normal case in any real
    /// deployment. Matches `host` in the Python and TypeScript bindings.
    pub host: String,
    /// Bind port. Matches `port` in the Python and TypeScript bindings.
    pub port: u16,
    /// Public endpoint published in the Agent Card's `supportedInterfaces[].url`.
    /// **Not** the socket to bind — see [`host`](Self::host) / [`port`](Self::port).
    /// Empty means "derive from host and port", as Python's
    /// `url: str | None = None` documents.
    pub url: String,
    pub execution_timeout: u64,
    pub explorer: bool,
    pub metrics: bool,
    /// Register apcore `sys.*` modules (health/usage/manifest). Off by default.
    pub sys_modules: bool,
    /// Allowed CORS origins. Empty = no CORS layer.
    pub cors_origins: Vec<String>,
    /// Forward apcore's own reason for a governance refusal instead of the fixed
    /// per-class string (srs FR-ERR-011). Off by default.
    ///
    /// The *class* of refusal is conveyed either way — `Access denied`,
    /// `Approval denied`, `Approval timed out`, each with its own JSON-RPC code.
    /// This flag decides only whether the *detail* travels with it. A server
    /// whose callers are its own agents wants it on: that is what the apcore MCP
    /// binding reports today, so an operator comparing the two transports
    /// otherwise sees the reason on one and not the other.
    pub disclose_refusal_reason: bool,
    /// Hosted artifact URL projection for authenticated unary calls. Off by default.
    pub artifact_links: Option<ArtifactLinkPolicy>,
    /// A2A 1.0 webhook destination policy. Off by default.
    pub push_notifications: Option<PushNotificationPolicy>,
    /// Host governance for Registry, extension directory, and OpenAPI backends.
    /// A supplied Executor owns its own governance and cannot be combined with this field.
    pub governance: Option<GovernedConfig>,
    /// Authenticator used by network serving and router assembly. The explicit
    /// authenticator passed to `*_with_auth` takes precedence when supplied.
    pub authenticator: Option<HostAuthenticator>,
    /// Toolkit discoverer for the extension-directory backend. Supply one with a module factory.
    #[cfg(feature = "a2a-host")]
    pub extension_discoverer: Option<Arc<DefaultDiscoverer>>,
}

impl Default for APCoreA2AConfig {
    fn default() -> Self {
        Self {
            name: "apcore-a2a".to_string(),
            description: "apcore A2A agent".to_string(),
            version: crate::a2a::VERSION.to_string(),
            host: "0.0.0.0".to_string(),
            port: 8000,
            url: "http://localhost:8000".to_string(),
            execution_timeout: 300,
            explorer: false,
            metrics: false,
            sys_modules: false,
            cors_origins: vec![],
            disclose_refusal_reason: false,
            artifact_links: None,
            push_notifications: None,
            governance: None,
            authenticator: None,
            #[cfg(feature = "a2a-host")]
            extension_discoverer: None,
        }
    }
}

pub struct APCoreA2A {
    config: APCoreA2AConfig,
}

pub struct APCoreA2ABuilder {
    config: APCoreA2AConfig,
}

impl APCoreA2ABuilder {
    pub fn new() -> Self {
        Self {
            config: APCoreA2AConfig::default(),
        }
    }

    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.config.name = name.into();
        self
    }

    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.config.description = desc.into();
        self
    }

    /// The endpoint published in the Agent Card. Does **not** change what the
    /// server binds — use [`host`](Self::host) / [`port`](Self::port) for that.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.config.url = url.into();
        self
    }

    /// The host to bind. Defaults to `0.0.0.0`.
    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.config.host = host.into();
        self
    }

    /// The port to bind. Defaults to `8000`.
    pub fn port(mut self, port: u16) -> Self {
        self.config.port = port;
        self
    }

    /// Forward apcore's own reason for a governance refusal (srs FR-ERR-011).
    pub fn disclose_refusal_reason(mut self, disclose: bool) -> Self {
        self.config.disclose_refusal_reason = disclose;
        self
    }

    /// Enable hosted artifact URLs with the supplied host policy.
    pub fn artifact_links(mut self, policy: ArtifactLinkPolicy) -> Self {
        self.config.artifact_links = Some(policy);
        self
    }

    /// Enable A2A 1.0 webhooks for the configured trusted origins.
    pub fn push_notifications(mut self, policy: PushNotificationPolicy) -> Self {
        self.config.push_notifications = Some(policy);
        self
    }

    /// Assemble the backend with the host's authorizer, audit sink, and optional approval.
    pub fn governance(mut self, governance: GovernedConfig) -> Self {
        self.config.governance = Some(governance);
        self
    }

    /// Configure identity verification for the A2A transport.
    pub fn authenticator(mut self, authenticator: Arc<dyn Authenticator>) -> Self {
        self.config.authenticator = Some(HostAuthenticator::new(authenticator));
        self
    }

    /// Configure the Toolkit discoverer used for extension directory backends.
    #[cfg(feature = "a2a-host")]
    pub fn extension_discoverer(mut self, discoverer: DefaultDiscoverer) -> Self {
        self.config.extension_discoverer = Some(Arc::new(discoverer));
        self
    }

    /// Bind `host:port` and publish the matching `http://host:port` on the Agent
    /// Card, in one call. The common case for a server with no proxy in front.
    pub fn bind(mut self, host: impl Into<String>, port: u16) -> Self {
        self.config.host = host.into();
        self.config.port = port;
        self.config.url = format!("http://{}:{}", self.config.host, port);
        self
    }

    pub fn build(self) -> APCoreA2A {
        APCoreA2A {
            config: self.config,
        }
    }
}

impl Default for APCoreA2ABuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl APCoreA2A {
    pub fn builder() -> APCoreA2ABuilder {
        APCoreA2ABuilder::new()
    }

    pub fn config(&self) -> &APCoreA2AConfig {
        &self.config
    }
}

/// Discover apcore modules from an extensions directory into a fresh
/// [`Registry`].
///
/// Shared with the CLI so that a *mixed* deployment — an extensions directory
/// plus an OpenAPI document — populates one registry through the same discovery
/// path `BackendSource::ExtensionsDir` uses, rather than a second copy of it.
#[cfg(feature = "a2a-host")]
pub(crate) async fn discover_extensions(path: &Path) -> Result<Arc<Registry>, APCoreA2AError> {
    discover_extensions_with(path, Arc::new(DefaultDiscoverer::new())).await
}

#[cfg(feature = "a2a-host")]
async fn discover_extensions_with(
    path: &Path,
    discoverer: Arc<DefaultDiscoverer>,
) -> Result<Arc<Registry>, APCoreA2AError> {
    let registry = Arc::new(Registry::new());
    discoverer
        .register_into(&registry, &[path.to_string_lossy().to_string()])
        .await
        .map_err(|e| APCoreA2AError::Server(e.to_string()))?;
    Ok(registry)
}

/// Resolve a [`BackendSource`] into an apcore [`Executor`] and, when available,
/// the shared `Arc<Registry>` (needed to register `sys.*` modules). The pure
/// `Executor` backend owns its registry internally, so no handle is returned.
async fn resolve_backend(
    source: BackendSource,
    config: &mut APCoreA2AConfig,
) -> Result<
    (
        Arc<Executor>,
        Option<Arc<Registry>>,
        Option<Arc<apcore::entry::BoundEntry>>,
    ),
    APCoreA2AError,
> {
    let governance = config.governance.take();
    if let Some(host) = &governance {
        if matches!(&source, BackendSource::Executor(_) | BackendSource::BoundEntry(_)) {
            return Err(APCoreA2AError::Config(
                "governance must be configured on the supplied Executor or BoundEntry".to_owned(),
            ));
        }
        if host.authorizer.is_none() || host.audit_sink.is_none() {
            return Err(APCoreA2AError::Config(
                "governed backends require an Authorizer and an AuditSink".to_owned(),
            ));
        }
    }
    let registry = match source {
        BackendSource::Executor(executor) => return Ok((executor, None, None)),
        BackendSource::BoundEntry(entry) => {
            if entry.is_closed() {
                return Err(APCoreA2AError::Config(format!(
                    "BoundEntry '{}' is closed",
                    entry.scope().entry_id
                )));
            }
            if !entry.scope().remote {
                return Err(APCoreA2AError::Config(
                    "A2A serving does not permit a local BoundEntry".to_owned(),
                ));
            }
            return Ok((Arc::clone(entry.executor()), None, Some(entry)));
        }
        #[cfg(feature = "a2a-host")]
        BackendSource::ExtensionsDir(path) => match config.extension_discoverer.take() {
            Some(discoverer) => discover_extensions_with(&path, discoverer).await?,
            None => discover_extensions(&path).await?,
        },
        BackendSource::Registry(registry) => registry,
        #[cfg(feature = "openapi")]
        BackendSource::OpenApi { spec, options } => {
            crate::a2a::openapi_backend::openapi_backend_from_spec(
                &spec,
                Arc::new(Registry::new()),
                *options,
            )
            .await?
        }
    };
    let Some(governance) = governance else {
        return Err(APCoreA2AError::Config(
            "A2A serving requires explicit remote governance (non-permissive Authorizer and real AuditSink) or a remote BoundEntry".to_owned(),
        ));
    };
    let executor = Executor::in_memory_governed(registry.clone(), governance);
    Ok((Arc::new(executor), Some(registry), None))
}

/// Build the A2A ASGI-equivalent app (axum [`Router`]) and Agent Card without
/// starting a server. Useful for embedding and tests.
pub async fn build_app(
    source: BackendSource,
    config: APCoreA2AConfig,
) -> Result<(Router, AgentCard), APCoreA2AError> {
    build_app_with_auth(source, config, None).await
}

/// Like [`build_app`], but applies an [`Authenticator`] (JWT/Bearer auth
/// middleware + agent-card security schemes). Discovery and health stay public.
pub async fn build_app_with_auth(
    source: BackendSource,
    config: APCoreA2AConfig,
    auth: Option<Arc<dyn Authenticator>>,
) -> Result<(Router, AgentCard), APCoreA2AError> {
    // An empty `url` means "derive from host and port", matching Python's
    // documented `url: str | None = None` default. The Agent Card must always
    // publish something resolvable.
    let mut config = config;
    let auth = auth.or_else(|| config.authenticator.take().map(|auth| auth.0));
    if config.url.trim().is_empty() {
        config.url = format!("http://{}:{}", config.host, config.port);
    }
    #[cfg(not(feature = "ops"))]
    if config.sys_modules {
        return Err(APCoreA2AError::Config(
            "system modules require the ops feature".to_owned(),
        ));
    }
    let (executor, registry, bound_entry) = resolve_backend(source, &mut config).await?;
    if !executor.remote_governance_ready() {
        return Err(APCoreA2AError::Config(
            "A2A serving requires a remote-governance-ready Executor or BoundEntry \
             (non-permissive Authorizer and real AuditSink with audit enabled)"
                .to_owned(),
        ));
    }
    #[cfg(not(feature = "ops"))]
    let _ = registry;
    if executor.registry().list(None, None, None).is_empty() {
        return Err(APCoreA2AError::EmptyRegistry);
    }

    // Optionally register apcore's system.* modules (health/usage/manifest).
    // Requires a shared registry handle, so it is unavailable for the
    // pure-Executor backend.
    //
    // The config is built here rather than passed as `Config::default()`:
    // `register_sys_modules` reads `sys_modules.enabled` and returns an empty
    // context when it is absent, so the default config registered nothing while
    // `let _ =` swallowed the fact that it had (apcore-a2a#5). The result is now
    // inspected, and a failure is reported rather than discarded.
    //
    // `sys_modules.events` has no route in through this binding, so
    // `sys_modules = true` alone registers the six read modules and no
    // `system.control.*` — matching the Python and TypeScript bindings.
    #[cfg(feature = "ops")]
    if config.sys_modules {
        match &registry {
            Some(reg) => {
                let mut options = crate::ops::RegisterSysModulesOptions::default();
                options
                    .initial_config
                    .insert("sys_modules.enabled".to_string(), serde_json::json!(true));
                match crate::ops::register_sys_modules(reg, options) {
                    Ok(_) => {
                        let ids: Vec<String> =
                            reg.list(None, Some("system."), None).into_iter().collect();
                        tracing::info!(
                            modules = ?ids,
                            "Registered apcore system modules"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "register_sys_modules failed — continuing without system modules"
                        );
                    }
                }
            }
            None => {
                tracing::warn!(
                    "sys_modules requested but backend is an Executor; pass a Registry or extensions dir to enable system.* modules"
                );
            }
        }
    }

    warn_on_unprotected_control_surface(&executor);

    let part_converter = PartConverter::new(SchemaConverter::new());
    let mut agent_executor =
        ApCoreAgentExecutor::new(executor.clone(), part_converter, config.execution_timeout)
            .with_disclose_refusal_reason(config.disclose_refusal_reason);
    if let Some(entry) = bound_entry {
        agent_executor = agent_executor.with_bound_entry(entry);
    }
    if let Some(policy) = config.artifact_links {
        agent_executor = agent_executor.with_artifact_links(policy);
    }
    let factory = A2AServerFactory::new();
    let mut opts = CreateOptions::new(
        Arc::new(agent_executor),
        &config.name,
        &config.description,
        &config.version,
        &config.url,
    )
    .with_explorer(config.explorer, "/explorer");
    if let Some(authenticator) = auth {
        opts = opts.with_auth(authenticator);
    }
    if let Some(policy) = config.push_notifications {
        opts = opts.with_push_notifications(policy);
    }
    let (router, card) = factory.create(executor.registry(), opts);
    let router = apply_cors(router, &config.cors_origins);
    Ok((router, card))
}

/// Apply a CORS layer (outermost, so preflight bypasses auth) when origins are
/// configured. No-op for an empty origin list.
fn apply_cors(router: Router, origins: &[String]) -> Router {
    if origins.is_empty() {
        return router;
    }
    use axum::http::{header, HeaderValue, Method};
    use tower_http::cors::CorsLayer;
    let allowed: Vec<HeaderValue> = origins.iter().filter_map(|o| o.parse().ok()).collect();
    let cors = CorsLayer::new()
        .allow_origin(allowed)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION]);
    router.layer(cors)
}

/// The socket to bind, from `host` and `port`.
///
/// Previously this was string-split out of `config.url` — `url.split("://")
/// .nth(1).unwrap_or("0.0.0.0:8000")` — which conflated the endpoint the Agent
/// Card publishes with the socket the server binds, and failed in three silent
/// ways. A scheme-less value like `127.0.0.1:18999` has no `://`, so the
/// fallback took over and an operator who deliberately typed a loopback address
/// published every skill on **every interface**, on a port they never chose,
/// with nothing logged. A path (`http://127.0.0.1:8080/a2a`) or a missing port
/// (`http://127.0.0.1`) reached `TcpListener::bind` as garbage and failed with
/// an address-parse error naming neither the URL nor the cause.
///
/// `host` and `port` are typed, so none of those are expressible. The error path
/// that remains — a host string that does not resolve — names both values.
pub fn bind_addr(config: &APCoreA2AConfig) -> Result<String, APCoreA2AError> {
    if config.host.trim().is_empty() {
        return Err(APCoreA2AError::Server(
            "config.host is empty; set it to a bind address such as \"127.0.0.1\" or \"0.0.0.0\""
                .to_string(),
        ));
    }
    // An IPv6 literal must be bracketed before being joined to a port.
    let host = if config.host.contains(':') && !config.host.starts_with('[') {
        format!("[{}]", config.host)
    } else {
        config.host.clone()
    };
    Ok(format!("{host}:{}", config.port))
}

/// Warn when the server binds every interface with no authentication.
///
/// The Python (`__main__.py`) and TypeScript (`cli.ts`) bindings have always
/// emitted this; the Rust binding had no equivalent, so the one configuration
/// that most deserves a line in the log produced none.
/// Warn when `system.control.*` is served with nothing gating it (srs FR-AGC-007).
///
/// Reads apcore's `Executor::governance_state` (apcore `PROTOCOL_SPEC` §6.6.5),
/// which answers "is a gate *engaging*" rather than "is an ACL *attached*" — the
/// ACL and approval gates are pipeline *steps*, and the `internal`, `testing` and
/// `minimal` strategies remove them, so an executor can hold an ACL that no step
/// ever consults. This crate has `Executor::acl` right there as a public field
/// and reading it would answer the wrong question.
///
/// The public Agent Card omits `system.*` (FR-AGC-003 criterion 12).
/// Registered controls still have dispatch routes. Core's default approval
/// gate fails closed for annotated controls without a handler. Explicit
/// non-strict policies or strategies without governance gates can leave
/// controls unprotected.
fn warn_on_unprotected_control_surface(executor: &apcore::Executor) {
    if executor.governance_state().unprotected_control_surface {
        tracing::warn!(
            "apcore system.control.* modules are registered and no built-in governance gate \
             engages for them (no ACL, no ApprovalHandler, or a strategy without the gates). \
             They are withheld from the public Agent Card but remain callable. Configure an \
             acl/ directory, an ApprovalHandler, or ExecutionPolicy with strict = true."
        );
    }
}

/// Build and serve the governed app using the configured authenticator.
pub async fn async_serve(
    source: BackendSource,
    config: APCoreA2AConfig,
) -> Result<(), APCoreA2AError> {
    async_serve_with_auth(source, config, None).await
}

/// Like [`async_serve`], with an optional override for the configured authenticator.
pub async fn async_serve_with_auth(
    source: BackendSource,
    mut config: APCoreA2AConfig,
    auth: Option<Arc<dyn Authenticator>>,
) -> Result<(), APCoreA2AError> {
    let auth = auth
        .or_else(|| config.authenticator.take().map(|auth| auth.0))
        .ok_or_else(|| {
            APCoreA2AError::Config("governed network serving requires an Authenticator".to_owned())
        })?;
    let ready = match &source {
        BackendSource::Executor(executor) => executor.remote_governance_ready(),
        BackendSource::BoundEntry(entry) => {
            !entry.is_closed()
                && entry.scope().remote
                && entry.executor().remote_governance_ready()
        }
        _ => config.governance.as_ref().is_some_and(|governed| {
            governed.authorizer.is_some() && governed.audit_sink.is_some()
        }),
    };
    if !ready {
        return Err(APCoreA2AError::Config(
            "network serving requires a governed Executor with an Authorizer and an AuditSink"
                .to_owned(),
        ));
    }
    let addr = bind_addr(&config)?;
    let host = config.host.clone();
    let port = config.port;
    let (router, _card) = build_app_with_auth(source, config, Some(auth)).await?;
    let listener = tokio::net::TcpListener::bind(&addr).await.map_err(|e| {
        APCoreA2AError::Server(format!(
            "failed to bind {addr} (host={:?}, port={}): {e}",
            host, port
        ))
    })?;
    axum::serve(listener, router)
        .await
        .map_err(|e| APCoreA2AError::Server(e.to_string()))?;
    Ok(())
}

/// Convenience function to serve modules as an A2A agent (alias for [`async_serve`]).
pub async fn serve(source: BackendSource, config: APCoreA2AConfig) -> Result<(), APCoreA2AError> {
    async_serve(source, config).await
}
