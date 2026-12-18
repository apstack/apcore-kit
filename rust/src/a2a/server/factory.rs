//! A2AServerFactory — wires all components into an axum Router (A2A 1.0).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::{
    extract::{rejection::NestedPathRejection, NestedPath, OriginalUri, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};

use apcore::registry::registry::Registry;

use super::push::{PushNotificationPolicy, PushNotifications};
use crate::a2a::adapters::agent_card::{AgentCapabilities, AgentCard, AgentCardBuilder};
use crate::a2a::adapters::errors::register_a2a_error_formatter;
use crate::a2a::adapters::skill_mapper::SkillMapper;
use crate::a2a::apcore_a2a::APCoreA2AError;
use crate::a2a::auth::middleware::AuthMiddlewareLayer;
use crate::a2a::auth::protocol::Authenticator;
use crate::a2a::server::executor::ApCoreAgentExecutor;
use crate::a2a::server::handlers::{
    self, explorer_card as explorer_card_handler, explorer_html, jsonrpc_with_uri, AppState,
    AuthIdentity, FilteredCard,
};
use crate::a2a::server::wire::{WireVersion, VERSION_HEADER, VERSION_NOT_SUPPORTED};
use crate::a2a::storage::{InMemoryPushConfigStore, InMemoryTaskStore, PushConfigStore, TaskStore};

/// Everything [`A2AServerFactory::create`] needs to build a server.
///
/// A struct rather than a parameter list: `create` had grown to ten positional
/// arguments behind `#[allow(clippy::too_many_arguments)]`, and every new
/// component was another breaking signature change. Adding a field here is
/// breaking only for callers that build it with a struct literal, which they
/// can avoid via [`CreateOptions::new`] plus the `with_*` setters.
pub struct CreateOptions {
    pub executor: Arc<ApCoreAgentExecutor>,
    pub task_store: Arc<dyn TaskStore>,
    pub push_config_store: Arc<dyn PushConfigStore>,
    pub push_notifications: Option<PushNotificationPolicy>,
    pub name: String,
    pub description: String,
    pub version: String,
    pub url: String,
    pub auth: Option<Arc<dyn Authenticator>>,
    pub explorer: bool,
    pub explorer_prefix: String,
}

impl CreateOptions {
    /// Options with the default in-memory stores, no authenticator and the
    /// Explorer disabled.
    pub fn new(
        executor: Arc<ApCoreAgentExecutor>,
        name: impl Into<String>,
        description: impl Into<String>,
        version: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            executor,
            task_store: Arc::new(InMemoryTaskStore::new()),
            push_config_store: Arc::new(InMemoryPushConfigStore::new()),
            push_notifications: None,
            name: name.into(),
            description: description.into(),
            version: version.into(),
            url: url.into(),
            auth: None,
            explorer: false,
            explorer_prefix: "/explorer".to_string(),
        }
    }

    /// Use a custom task store. See the [`TaskStore`] contract: a store that
    /// ignores its `CallContext` disables task isolation.
    pub fn with_task_store(mut self, task_store: Arc<dyn TaskStore>) -> Self {
        self.task_store = task_store;
        self
    }

    /// Use a custom push-notification config store. Pair it with a persistent
    /// [`TaskStore`], or a restart restores tasks whose webhook targets are
    /// gone.
    pub fn with_push_config_store(mut self, store: Arc<dyn PushConfigStore>) -> Self {
        self.push_config_store = store;
        self
    }

    /// Enable A2A 1.0 webhooks for the configured trusted origins.
    pub fn with_push_notifications(mut self, policy: PushNotificationPolicy) -> Self {
        self.push_notifications = Some(policy);
        self
    }

    /// Require authentication, and derive the card's security schemes from it.
    pub fn with_auth(mut self, auth: Arc<dyn Authenticator>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Serve the Explorer UI at `prefix`.
    pub fn with_explorer(mut self, enabled: bool, prefix: impl Into<String>) -> Self {
        self.explorer = enabled;
        self.explorer_prefix = prefix.into();
        self
    }
}

/// Factory for building the A2A 1.0 server application.
pub struct A2AServerFactory {
    _skill_mapper: SkillMapper,
    agent_card_builder: AgentCardBuilder,
}

impl Default for A2AServerFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl A2AServerFactory {
    pub fn new() -> Self {
        register_a2a_error_formatter();

        let skill_mapper = SkillMapper::new();
        let agent_card_builder = AgentCardBuilder::new(skill_mapper.clone());
        Self {
            _skill_mapper: skill_mapper,
            agent_card_builder,
        }
    }

    pub fn create(
        &self,
        registry: &Registry,
        opts: CreateOptions,
    ) -> Result<(Router, AgentCard), APCoreA2AError> {
        if !opts.executor.remote_entry_matches(registry) {
            return Err(APCoreA2AError::Config(
                "A2A factory requires a live Authorized or HostManaged remote BoundEntry for its registry".to_owned(),
            ));
        }
        if opts.auth.is_none() {
            return Err(APCoreA2AError::Config(
                "A2A factory requires an Authenticator".to_owned(),
            ));
        }
        let CreateOptions {
            executor,
            task_store,
            push_config_store,
            push_notifications,
            name,
            description,
            version,
            url,
            auth,
            explorer,
            explorer_prefix,
        } = opts;
        // Security schemes (and the extended-card flag) are derived from the
        // authenticator, if one is configured.
        let security_schemes = auth.as_ref().and_then(|a| a.security_schemes());
        let capabilities = AgentCapabilities {
            streaming: true,
            push_notifications: push_notifications.is_some(),
            extensions: vec![],
            // Advertised only when this binding actually serves it
            // (srs FR-AGC-006). With an `Authenticator` configured, the
            // `GetExtendedAgentCard` method and the
            // `/agent/authenticatedExtendedCard` route are both wired below, so
            // the flag and the behaviour agree. Without one, the endpoint 404s
            // and this stays `false` — a client is entitled to read the flag and
            // call the method (A2A §3.2.x), so advertising an unserved
            // capability is worse than not advertising it.
            extended_agent_card: auth.is_some(),
        };

        let agent_card = self.agent_card_builder.build(
            registry,
            &name,
            &description,
            &version,
            &url,
            capabilities,
            security_schemes,
        );

        let card_value = serde_json::to_value(&agent_card).unwrap();

        // Skills whose module is annotated `requires_approval` are withheld from
        // the public card (srs FR-AGC-003) and restored on the extended one
        // (srs FR-AGC-004). Resolved once from the registry: an annotation
        // cannot change for the life of a descriptor.
        let approval_gated: HashSet<String> = agent_card
            .skills
            .iter()
            .filter(|skill| {
                registry
                    .get_definition(&skill.id)
                    .ok()
                    .flatten()
                    .and_then(|def| def.annotations)
                    .is_some_and(|ann| ann.requires_approval)
            })
            .map(|skill| skill.id.clone())
            .collect();

        // The public card is filtered for the anonymous principal once, here,
        // rather than per request on an auth-exempt route.
        let public_card_value = Arc::new(handlers::public_card(
            &card_value,
            &executor,
            &approval_gated,
        ));

        // The extended card carries the full skill set, filtered per
        // authenticated identity at request time. Absent without an
        // authenticator, matching `capabilities.extendedAgentCard`.
        let extended_card = auth
            .is_some()
            .then(|| Arc::new(FilteredCard::new(Arc::new(card_value.clone()))));

        // Explorer card: agent card enriched with per-skill input schemas.
        let explorer_card = {
            let mut card = card_value.clone();
            let mut schemas = serde_json::Map::new();
            for skill in &agent_card.skills {
                if let Some(def) = registry.get_definition(&skill.id).ok().flatten() {
                    if def.input_schema.is_object() {
                        schemas.insert(skill.id.clone(), def.input_schema);
                    }
                }
            }
            if !schemas.is_empty() {
                if let Some(obj) = card.as_object_mut() {
                    obj.insert("_inputSchemas".to_string(), Value::Object(schemas));
                }
            }
            Arc::new(FilteredCard::new(Arc::new(card)))
        };

        // Known skill (module) ids for request-time validation, and their input
        // schemas so an inbound TextPart can be parsed against the right shape.
        let module_ids = registry.list(None, None, None);
        let input_schemas: HashMap<String, Value> = module_ids
            .iter()
            .filter_map(|module_id| {
                let def = registry.get_definition(module_id).ok().flatten()?;
                def.input_schema
                    .is_object()
                    .then(|| (module_id.clone(), def.input_schema))
            })
            .collect();
        let skill_ids: HashSet<String> = module_ids.into_iter().collect();

        let push_notifications = push_notifications
            .map(|policy| Arc::new(PushNotifications::new(policy, push_config_store.clone())));
        let http = push_notifications
            .as_deref()
            .map(PushNotifications::client)
            .unwrap_or_else(|| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .expect("build legacy webhook HTTP client")
            });
        let requires_partition = executor.requires_trusted_partition();
        let state = AppState {
            executor,
            task_store,
            skill_ids: Arc::new(skill_ids),
            input_schemas: Arc::new(input_schemas),
            agent_card: public_card_value,
            extended_card,
            explorer_card,
            running_tasks: Default::default(),
            push_notifications,
            push_config_store,
            http,
        };

        let mut router = Router::new()
            .route("/", post(jsonrpc_with_uri))
            .route("/health", get(health))
            // A2A 1.0 primary discovery path + 0.3 compat alias.
            .route("/.well-known/agent-card.json", get(serve_card))
            .route("/.well-known/agent.json", get(serve_card))
            // srs FR-AGC-004. Deliberately absent from the auth-exempt list
            // below, so an unauthenticated request is rejected by the middleware
            // rather than by this handler.
            .route("/agent/authenticatedExtendedCard", get(serve_extended_card));

        // Explorer UI (opt-in) at the configured prefix.
        if explorer {
            let prefix = explorer_prefix.trim_end_matches('/');
            let card_path = format!("{prefix}/agent-card");
            router = router.route(prefix, get(explorer_html)).route(
                &card_path,
                get({
                    let card_path = card_path.clone();
                    move |State(state),
                          identity,
                          OriginalUri(uri): OriginalUri,
                          nesting: Result<NestedPath, NestedPathRejection>| async move {
                        let Json(mut card) = explorer_card_handler(State(state), identity).await;
                        let mount = uri
                            .path()
                            .strip_suffix(&card_path)
                            .filter(|path| !path.starts_with("//") && !path.contains('\\'));
                        if let (Some(mount), Some(fields)) = (mount, card.as_object_mut()) {
                            // Axum maps the child's `/` to the exact configured
                            // mount, including its optional trailing slash. The
                            // original URI has any mount parameters resolved.
                            let rpc_path = if mount.is_empty()
                                || nesting.is_ok_and(|path| path.as_str().ends_with('/'))
                            {
                                format!("{mount}/")
                            } else {
                                mount.to_owned()
                            };
                            fields.insert("_rpcPath".into(), json!(rpc_path));
                        }
                        Json(card)
                    }
                }),
            );
        }

        let mut router = router.with_state(state);

        // Apply auth middleware (if configured). Discovery + health stay public.
        if let Some(authenticator) = auth {
            // Note: a `/metrics` endpoint is not yet implemented in the Rust SDK
            // (Python/TS-only), so it is intentionally absent from this list.
            let exempt = vec![
                "/.well-known/agent-card.json".to_string(),
                "/.well-known/agent.json".to_string(),
                "/health".to_string(),
            ];
            router = router.layer(
                AuthMiddlewareLayer::new(authenticator, exempt)
                    .require_trusted_partition(requires_partition),
            );
        }

        Ok((router, agent_card))
    }
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "healthy" }))
}

async fn serve_card(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Response {
    card_response(&headers, &uri, || Some(state.agent_card.as_ref().clone()))
}

fn card_response(headers: &HeaderMap, uri: &Uri, card: impl FnOnce() -> Option<Value>) -> Response {
    let result = match WireVersion::negotiate(headers, uri, WireVersion::V1) {
        Ok(version) => match card() {
            Some(card) => Json(version.project_card(card)).into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Extended agent card is not configured" })),
            ).into_response(),
        },
        Err(()) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": { "code": VERSION_NOT_SUPPORTED, "message": "Version not supported" } })),
        ).into_response(),
    };
    ([(header::VARY, VERSION_HEADER)], result).into_response()
}

/// `GET /agent/authenticatedExtendedCard` (srs FR-AGC-004).
///
/// 404 when no `Authenticator` is configured, which is the same condition under
/// which `capabilities.extendedAgentCard` is `false`.
async fn serve_extended_card(
    State(state): State<AppState>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Response {
    card_response(&headers, &uri, || {
        handlers::extended_agent_card(&state, identity.as_ref())
    })
}

/// Register the `apcore-a2a` namespace on the Config instance used by the CLI.
#[cfg(all(feature = "a2a-host", feature = "openapi"))]
pub(crate) fn a2a_config() -> Result<crate::config::Config, apcore::ModuleError> {
    use crate::config::{Config, EnvStyle, NamespaceRegistration};
    let mut config = Config::new();
    config.register_namespace_full(NamespaceRegistration {
        name: "apcore-a2a".to_string(),
        env_prefix: Some("APCORE_A2A".to_string()),
        defaults: Some(json!({
            "execution_timeout": 300,
            "cors_origins": [],
            "explorer": false,
            "metrics": false,
            "push_notifications": false,
            // OpenAPI backend (feature F-12) — {spec, base_url, prefix, include,
            // exclude, include_deprecated, timeout, headers,
            // acknowledge_unapproved_writes}. The first NESTED section in a
            // namespace whose five other keys are all scalars.
            //
            // `spec` is also the first path-typed key here, and apcore 0.30.0's
            // protections for path-typed keys do not reach it:
            // `Config::path_typed_keys()` is a hardcoded set of apcore's own five
            // keys and never consults a namespace registered through
            // `Config::register_namespace` (verified against apcore 0.30.0), and
            // the PROTOCOL_SPEC §9.2.1 requirement-5 empty-value discard is gated
            // on that same set — so `APCORE_A2A_OPENAPI_SPEC=` would arrive as an
            // ordinary override to "", a legal relative path to every filesystem
            // API and never the one an operator meant.
            // `openapi_backend::resolve_spec_location` owns the three rules instead.
            "openapi": null,
        })),
        schema: None,
        env_style: EnvStyle::default(),
        max_depth: 16,
        env_map: None,
    })?;
    Ok(config)
}
