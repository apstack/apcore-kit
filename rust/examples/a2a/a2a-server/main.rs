//! Self-contained runnable example: expose an apcore module as an A2A agent.
//!
//! This example serves the in-memory `demo.greet` module on loopback. Supply an
//! HS256 signing secret in `APCORE_JWT_SECRET` and use a token with `sub` and `exp`.
//!
//! Run it with:
//!
//! ```bash
//! # Serve the demo module on port 8000
//! cargo run --example a2a-server
//!
//! # Bind to a different URL/port if 8000 is taken (e.g. by a Docker container)
//! A2A_URL=http://localhost:8001 cargo run --example a2a-server
//! ```
//!
//! Once running, the agent is reachable at (default port 8000):
//!   - Agent Card:  http://localhost:8000/.well-known/agent-card.json  (0.3 alias: /.well-known/agent.json)
//!   - Health:      http://localhost:8000/health
//!   - Explorer UI: http://localhost:8000/explorer  (open in a browser)
//!
//! Probe it from another terminal:
//!
//! ```bash
//! curl http://localhost:8000/.well-known/agent-card.json     # Agent Card (A2A 1.0)
//! curl http://localhost:8000/health                          # Health check
//! # Invoke the skill over JSON-RPC (A2A message/send). The skill's inputs are
//! # passed as a `data` part; `metadata.skillId` selects the module:
//! curl -X POST http://localhost:8000/ \
//!   -H 'content-type: application/json' \
//!   -H "authorization: Bearer $A2A_TOKEN" \
//!   -d '{"jsonrpc":"2.0","id":"1","method":"message/send",
//!        "params":{"message":{"messageId":"m1","role":"ROLE_USER",
//!                             "parts":[{"data":{"name":"Tercel"}}]},
//!                  "metadata":{"skillId":"demo.greet"}}}'
//! # => artifacts[0].parts[0].data == {"greeting":"Hello, Tercel!"}
//! ```
//!
//! To serve your own modules from a registry instead, build an
//! `apcore::registry::Registry`, register your modules, and pass
//! `BackendSource::Registry(Arc::new(registry))` to `serve`.

use std::sync::Arc;

use apcore::authorizer::StaticAllowlistAuthorizer;
use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::Module;
use apcore::registry::registry::Registry;
use apcore::{GovernedConfig, InMemoryAuditSink};
use apcore_kit::a2a::{
    APCoreA2AConfig, APCoreA2AError, BackendSource, HostAuthenticator, JWTAuthenticator,
};
use async_trait::async_trait;
use serde_json::{json, Value};

/// A tiny demo module: greets the `name` it is given.
struct GreetModule;

#[async_trait]
impl Module for GreetModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "name": { "type": "string" } },
            "required": ["name"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "greeting": { "type": "string" } }
        })
    }

    fn description(&self) -> &str {
        "Greets the provided name"
    }

    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let name = inputs
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("world");
        Ok(json!({ "greeting": format!("Hello, {name}!") }))
    }
}

/// Build a registry holding the single `demo.greet` module.
fn demo_registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry
        .register_module("demo.greet", Box::new(GreetModule))
        .expect("register demo.greet module");
    Arc::new(registry)
}

#[tokio::main]
async fn main() {
    let source = BackendSource::Registry(demo_registry());
    let secret = std::env::var("APCORE_JWT_SECRET")
        .ok()
        .filter(|secret| secret.len() >= 32);
    let Some(secret) = secret else {
        eprintln!("Set APCORE_JWT_SECRET to an HS256 signing secret of at least 32 bytes.");
        std::process::exit(2);
    };
    let authenticator =
        JWTAuthenticator::new(secret).with_require_claims(vec!["sub".to_owned(), "exp".to_owned()]);
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(StaticAllowlistAuthorizer::new([
        (None, "demo.greet".to_owned()),
        (Some("@external".to_owned()), "demo.greet".to_owned()),
    ])));
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));

    // Bind URL is overridable via A2A_URL so the example can dodge a port
    // already taken by another server (e.g. a Docker container on :8000).
    let url = std::env::var("A2A_URL").unwrap_or_else(|_| "http://localhost:8000".to_string());
    let port = reqwest::Url::parse(&url)
        .ok()
        .and_then(|url| url.port())
        .unwrap_or(8000);

    let config = APCoreA2AConfig {
        name: "example-agent".to_string(),
        description: "apcore-a2a runnable example".to_string(),
        host: "127.0.0.1".to_string(),
        port,
        explorer: true,
        url,
        governance: Some(governance),
        authenticator: Some(HostAuthenticator::new(Arc::new(authenticator))),
        ..Default::default()
    };

    println!("Serving demo.greet on {} ...", config.url);
    println!("  Agent Card:  {}/.well-known/agent-card.json", config.url);
    println!("  Health:      {}/health", config.url);
    println!("  Explorer UI: {}/explorer", config.url);

    match apcore_kit::a2a::serve(source, config).await {
        Ok(()) => {}
        Err(APCoreA2AError::EmptyRegistry) => {
            // Unreachable here (the registry always has demo.greet), but kept so
            // the example stays correct if you swap in your own backend source.
            eprintln!("\nNo modules found in the registry.");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("\nFailed to start A2A server: {e}");
            let msg = e.to_string();
            if msg.contains("in use") || msg.contains("Address already") {
                eprintln!(
                    "The port is already taken by another process. \
                     Free it, or bind elsewhere:\n\
                     \n    A2A_URL=http://localhost:8001 cargo run --example a2a-server\n"
                );
            }
            std::process::exit(1);
        }
    }
}
