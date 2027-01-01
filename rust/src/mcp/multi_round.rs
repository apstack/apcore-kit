//! Opt-in preflight for MCP multi round-trip requests (SEP-2322).

// SEP-2577 deprecates sampling and roots, while SEP-2322 still permits both.
#![allow(deprecated)]

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rmcp::model::{
    ClientCapabilities, CreateMessageResult, ElicitRequestParams, ElicitResult, ElicitationAction,
    ErrorData, InputRequiredResult, ListRootsResult,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub use rmcp::model::{InputRequest, InputRequests, InputResponses};

use crate::mcp::auth::middleware::AUTH_IDENTITY;
use crate::schema_validation::matches_local_schema;

const MAX_PENDING: usize = 1024;
const MAX_ROUNDS: u8 = 10;
const DEFAULT_TTL: Duration = Duration::from_secs(300);

/// A preflight round, before an APCore tool or resource is dispatched.
pub struct MultiRoundContext {
    /// `tools/call` or `resources/read`.
    pub method: &'static str,
    /// MCP tool name or the resource URI.
    pub name: String,
    /// Original tool arguments. Empty for a resource read.
    pub arguments: Value,
    /// The current trusted caller, if the host authenticates this transport.
    pub identity: Option<apcore::Identity>,
    /// Capabilities advertised for this request.
    pub client_capabilities: ClientCapabilities,
    /// Responses to the immediately preceding challenge only.
    pub input_responses: InputResponses,
    /// App-owned state from the previous round, or `null` on the first round.
    pub state: Value,
    /// Zero on the initial request, increasing for each accepted resume.
    pub round: u8,
}

/// Preflight either requests client input or proceeds through ordinary APCore execution.
pub enum MultiRoundOutcome {
    /// Finish preflight. A tool may supply arguments to validate and use in the
    /// normal call. Resources use the original URI and accept no replacement arguments.
    Proceed { arguments: Option<Value> },
    /// Return the specified client requests and keep app-owned state on the server.
    InputRequired {
        input_requests: InputRequests,
        state: Value,
    },
}

type Handler = dyn Fn(
        MultiRoundContext,
    ) -> Pin<Box<dyn Future<Output = Result<MultiRoundOutcome, ErrorData>> + Send>>
    + Send
    + Sync;
type Selector = dyn Fn(&str, &str) -> bool + Send + Sync;

/// Hosts select targets with a method/name predicate.
/// Preflight may run more than once; only the final step dispatches to APCore.
/// A continuation stays with the running server and cannot be used across restarts.
/// Clients must negotiate MCP 2026-07-28 to call selected targets.
#[derive(Clone)]
pub struct MultiRound {
    selected: Arc<Selector>,
    handler: Arc<Handler>,
    ttl: Duration,
}

impl MultiRound {
    /// Create a preflight with the default five-minute lifetime for each challenge.
    pub fn new<S, F, Fut>(selected: S, handler: F) -> Self
    where
        S: Fn(&str, &str) -> bool + Send + Sync + 'static,
        F: Fn(MultiRoundContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<MultiRoundOutcome, ErrorData>> + Send + 'static,
    {
        Self {
            selected: Arc::new(selected),
            handler: Arc::new(move |context| Box::pin(handler(context))),
            ttl: DEFAULT_TTL,
        }
    }

    /// Change the time allowed for the client to answer a challenge.
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }
}

pub(crate) struct MultiRoundRuntime {
    config: MultiRound,
    pending: Mutex<HashMap<uuid::Uuid, Pending>>,
}

struct Pending {
    binding: [u8; 32],
    expires_at: Instant,
    requests: InputRequests,
    state: Value,
    round: u8,
}

pub(crate) enum Preflight {
    Proceed(Option<Value>),
    InputRequired(Value),
}

tokio::task_local! {
    /// True only for requests handled by a validated 2026-07-28 transport.
    pub(crate) static MODERN_MCP_REQUEST: bool;
}

pub(crate) fn is_modern_request() -> bool {
    MODERN_MCP_REQUEST.try_with(|value| *value).unwrap_or(false)
}

pub(crate) fn has_continuation(params: &Value) -> bool {
    params["requestState"] != Value::Null || params["inputResponses"] != Value::Null
}

pub(crate) fn invalid_state() -> ErrorData {
    ErrorData::invalid_params("Invalid or expired MCP request state", None)
}

impl MultiRoundRuntime {
    pub(crate) fn new(config: MultiRound) -> Self {
        Self {
            config,
            pending: Mutex::default(),
        }
    }

    pub(crate) fn handles(&self, method: &str, name: &str) -> bool {
        (self.config.selected)(method, name)
    }

    pub(crate) async fn run(
        &self,
        method: &'static str,
        name: String,
        arguments: Value,
        params: &Value,
        execution_meta: Option<&Value>,
    ) -> Result<Preflight, ErrorData> {
        let identity = AUTH_IDENTITY.try_with(Clone::clone).ok().flatten();
        let metadata = &params["_meta"];
        let client_capabilities: ClientCapabilities =
            serde_json::from_value(metadata["io.modelcontextprotocol/clientCapabilities"].clone())
                .unwrap_or_default();
        let binding = binding(method, &name, &arguments, identity.as_ref(), execution_meta);
        let (state, round, input_responses) = if has_continuation(params) {
            self.consume(binding, params)?
        } else {
            (Value::Null, 0, InputResponses::new())
        };
        let outcome = (self.config.handler)(MultiRoundContext {
            method,
            name,
            arguments,
            identity,
            client_capabilities: client_capabilities.clone(),
            input_responses,
            state,
            round,
        })
        .await?;
        match outcome {
            MultiRoundOutcome::Proceed { arguments } => {
                if arguments
                    .as_ref()
                    .is_some_and(|value| method != "tools/call" || !value.is_object())
                {
                    return Err(ErrorData::internal_error(
                        "Invalid arguments from MCP preflight",
                        None,
                    ));
                }
                Ok(Preflight::Proceed(arguments))
            }
            MultiRoundOutcome::InputRequired {
                input_requests,
                state,
            } => {
                if round >= MAX_ROUNDS {
                    return Err(ErrorData::invalid_params(
                        "MCP continuation round limit reached",
                        None,
                    ));
                }
                if !input_requests
                    .values()
                    .all(|req| supports_request(&client_capabilities, req))
                {
                    return Err(ErrorData::invalid_params(
                        "Client did not advertise the requested MCP input capability",
                        None,
                    ));
                }
                let request_state =
                    self.issue(binding, round + 1, state, input_requests.clone())?;
                let result = InputRequiredResult::new(
                    (!input_requests.is_empty()).then_some(input_requests),
                    Some(request_state.to_string()),
                );
                Ok(Preflight::InputRequired(
                    serde_json::to_value(result).map_err(|_| {
                        ErrorData::internal_error("Could not encode MCP input requests", None)
                    })?,
                ))
            }
        }
    }

    fn issue(
        &self,
        binding: [u8; 32],
        round: u8,
        state: Value,
        requests: InputRequests,
    ) -> Result<uuid::Uuid, ErrorData> {
        let mut pending = self.pending.lock().map_err(|_| store_error())?;
        let now = Instant::now();
        pending.retain(|_, step| step.expires_at > now);
        if pending.len() >= MAX_PENDING {
            return Err(ErrorData::internal_error(
                "MCP continuation capacity reached",
                None,
            ));
        }
        // This unguessable handle indexes server-owned state. Client changes can
        // only turn it into a failed lookup, not change the saved data or binding.
        let token = uuid::Uuid::new_v4();
        let expires_at = now.checked_add(self.config.ttl).ok_or_else(store_error)?;
        pending.insert(
            token,
            Pending {
                binding,
                expires_at,
                requests,
                state,
                round,
            },
        );
        Ok(token)
    }

    fn consume(
        &self,
        binding: [u8; 32],
        params: &Value,
    ) -> Result<(Value, u8, InputResponses), ErrorData> {
        let token = params["requestState"]
            .as_str()
            .and_then(|token| {
                token
                    .parse::<uuid::Uuid>()
                    .ok()
                    .filter(|uuid| uuid.to_string() == token)
            })
            .ok_or_else(invalid_state)?;
        let responses = if params["inputResponses"].is_null() {
            InputResponses::new()
        } else {
            serde_json::from_value(params["inputResponses"].clone())
                .map_err(|_| ErrorData::invalid_params("Invalid MCP input responses", None))?
        };
        let mut pending = self.pending.lock().map_err(|_| store_error())?;
        let step = pending
            .get(&token)
            .filter(|step| step.expires_at > Instant::now() && step.binding == binding)
            .ok_or_else(invalid_state)?;
        let responses = responses
            .into_iter()
            .filter_map(|(key, mut response)| {
                let request = step.requests.get(&key)?;
                Some(if validate_input_response(request, &mut response) {
                    Ok((key, response))
                } else {
                    Err(ErrorData::invalid_params(
                        "Invalid MCP input response",
                        None,
                    ))
                })
            })
            .collect::<Result<InputResponses, _>>()?;
        // Validation and removal take place under the same lock. Two concurrent
        // retries cannot both enter a host handler for the same challenge.
        let step = pending.remove(&token).ok_or_else(invalid_state)?;
        Ok((step.state, step.round, responses))
    }
}

fn store_error() -> ErrorData {
    ErrorData::internal_error("MCP continuation store unavailable", None)
}

fn binding(
    method: &str,
    name: &str,
    arguments: &Value,
    identity: Option<&apcore::Identity>,
    meta: Option<&Value>,
) -> [u8; 32] {
    let principal = identity.map(|identity| {
        let mut roles = identity.roles().to_vec();
        roles.sort_unstable();
        roles.dedup();
        json!([
            identity.issuer(),
            identity.id(),
            identity.identity_type(),
            roles,
            identity.authority_key(),
            identity.attrs()
        ])
    });
    let version = meta.and_then(|metadata| metadata.get("version_hint"));
    let approval = meta.and_then(|metadata| metadata.get("approvalId"));
    let mut value = json!([method, name, arguments, principal, version, approval]);
    value.sort_all_objects();
    Sha256::digest(value.to_string()).into()
}

fn supports_request(capabilities: &ClientCapabilities, request: &InputRequest) -> bool {
    match request {
        InputRequest::Elicitation(request) => {
            capabilities
                .elicitation
                .as_ref()
                .is_some_and(|supported| match request.params {
                    ElicitRequestParams::FormElicitationParams { .. } => {
                        // An empty elicitation capability retains legacy form support.
                        supported.form.is_some() || supported.url.is_none()
                    }
                    ElicitRequestParams::UrlElicitationParams { .. } => supported.url.is_some(),
                    _ => false,
                })
        }
        InputRequest::CreateMessage(request) => {
            capabilities.sampling.as_ref().is_some_and(|supported| {
                (request.params.tools.is_none() && request.params.tool_choice.is_none()
                    || supported.tools.is_some())
                    && (request.params.include_context.is_none() || supported.context.is_some())
            })
        }
        InputRequest::ListRoots(_) => capabilities.roots.is_some(),
        _ => false,
    }
}

fn validate_input_response(request: &InputRequest, response: &mut Value) -> bool {
    match request {
        InputRequest::Elicitation(request) => {
            let Ok(result) = serde_json::from_value::<ElicitResult>(response.clone()) else {
                return false;
            };
            if result.action != ElicitationAction::Accept {
                if let Some(object) = response.as_object_mut() {
                    object.remove("content");
                }
                return true;
            }
            match &request.params {
                ElicitRequestParams::FormElicitationParams {
                    requested_schema, ..
                } => result.content.as_ref().is_some_and(|content| {
                    serde_json::to_value(requested_schema)
                        .is_ok_and(|schema| matches_local_schema(content, &schema, true))
                }),
                ElicitRequestParams::UrlElicitationParams { .. } => result.content.is_none(),
                _ => false,
            }
        }
        InputRequest::CreateMessage(_) => {
            serde_json::from_value::<CreateMessageResult>(response.clone()).is_ok()
        }
        InputRequest::ListRoots(_) => {
            serde_json::from_value::<ListRootsResult>(response.clone()).is_ok()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expired_state_never_reenters_preflight() {
        let runtime = MultiRoundRuntime::new(
            MultiRound::new(
                |_, _| true,
                |context| async move {
                    assert_eq!(context.round, 0);
                    Ok(MultiRoundOutcome::InputRequired {
                        input_requests: InputRequests::new(),
                        state: json!({"private": "stored only on server"}),
                    })
                },
            )
            .with_ttl(Duration::ZERO),
        );
        let arguments = json!({"name": "same"});
        let Preflight::InputRequired(result) = runtime
            .run(
                "tools/call",
                "test.echo".into(),
                arguments.clone(),
                &json!({}),
                None,
            )
            .await
            .unwrap()
        else {
            panic!("expected input_required")
        };
        assert!(result.get("inputRequests").is_none());
        assert!(!result.to_string().contains("private"));
        let retry = json!({"requestState": result["requestState"]});
        let error = runtime
            .run("tools/call", "test.echo".into(), arguments, &retry, None)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code.0, -32602);
    }
}
