---
description: "Getting started guide: install the A2A surface, serve your first A2A agent, and call remote agents, with parallel Python, TypeScript, and Rust code examples and prerequisites."
---

# A2A quickstart

This guide installs the A2A surface of `apcore-kit` and the `apcore-a2a` command, serves your first agent, calls a remote agent, and
adds authentication — in Python, TypeScript, and Rust.

## Prerequisites

To serve native modules, start with an existing APCore project and at least one registered module. The [Core tutorial](https://apcore.apstack.org/getting-started/) covers Python, Rust, and TypeScript. The [SDK installation guide](../getting-started.md) lists the package and import names for each language.

---

## Installation

=== "Python"

    ```bash
    pip install 'apcore-kit[a2a]'
    ```

    Requires Python 3.11+ and `apcore` 0.35.0.

=== "TypeScript"

    ```bash
    npm install apcore-kit
    # or
    pnpm add apcore-kit
    ```

    Requires Node.js 20.10+ and `apcore-js` 0.35.0.

=== "Rust"

    ```bash
    cargo add apcore-kit --features a2a
    ```

    Or add it to `Cargo.toml`:

    ```toml
    [dependencies]
    apcore-kit = { version = "0.4", features = ["a2a"] }
    tokio = { version = "1", features = ["full"] }
    ```

    Requires Rust 1.88+ (edition 2021) and `apcore` 0.35.0.

---

## Serving an OpenAPI document instead

Point `apcore-a2a` at an OpenAPI 3.0/3.1 document to expose its operations as A2A skills backed by HTTP requests.

=== "Python"

    ```bash
    pip install 'apcore-kit[a2a,openapi]'
    apcore-a2a serve --from-openapi ./openapi.yaml --openapi-prefix my-api
    ```

=== "TypeScript"

    ```bash
    npm install apcore-kit
    npm exec -- apcore-a2a serve --from-openapi ./openapi.yaml --openapi-prefix my-api
    ```

=== "Rust"

    ```bash
    cargo install apcore-kit --locked --features a2a-host,openapi --bin apcore-a2a
    apcore-a2a --from-openapi ./openapi.yaml --openapi-prefix my-api
    ```

!!! danger "Read this before pointing it at an API that can change things"
    An OpenAPI document describes an API's *shape*. It says nothing about the *consequences*
    of calling an operation, so the Toolkit never infers `requires_approval` — a
    `POST /charges` that moves money is annotated exactly like a `POST /echo`.

    The public Agent Card is a discovery document and can be read without
    authentication. A scanned write operation without an approval requirement
    can appear there when the discovery policy allows it. Remote invocation
    still requires a verified identity and a Core BoundEntry. Use a default-deny
    policy and an explicit annotation for operations with side effects.

    The recommended shape sets a `prefix` and denies by default, which closes both the
    invocation gap and the discovery exposure:

    ```yaml
    apcore-a2a:
      openapi:
        spec: "https://api.example.com/openapi.json"
        prefix: petstore
      acl:
        default_effect: deny
        rules:
          - callers: ["@external"]
            targets: ["petstore.pets.get"]
            effect: allow
          - callers: ["@external"]
            targets: ["petstore.*"]
            effect: deny
    ```

    A prefixed catch-all deny holds no matter what the upstream API renames. An allow-list
    of operation names fails *closed* when an ID changes, which is the safe direction.

Each skill's ID is the module ID the Toolkit derives, already in apcore's ID
alphabet — `operationId: listPets` under `prefix: petstore` becomes `petstore.list_pets` — so write
ACL rules against that form, not against the `operationId` as the document spells it.

See [OpenAPI Backend](../layers/toolkit-openapi.md) for the full feature, including how module IDs
are derived, which operations are skipped, and what happens to operations your document does not
document.

---

## Step 1: Serve Your Modules as an A2A Agent

=== "Python"

    ```python
    from apcore_kit.a2a import serve
    from apcore_kit.toolkit import create_discovery_registry

    # 1. Discover modules from the extensions directory
    registry = create_discovery_registry(["./extensions"])

    # 2. Launch the A2A server (blocks until shutdown)
    serve(registry, name="My Agent", port=8000)
    ```

=== "TypeScript"

    ```typescript
    import { serve } from "apcore-kit/a2a";
    import { createDiscoveryRegistry } from "apcore-kit/toolkit";

    const registry = await createDiscoveryRegistry(["./extensions"]);

    serve(registry, {
      name: "My Agent",
      port: 8000,
    });
    ```

=== "Rust"

    Rust network serving requires an `Authenticator` and a governed executor. See the
    complete governed example in [Step 2](#step-2-define-a-module). For the
    extension-directory backend, enable the `a2a-host` feature and use
    `BackendSource::ExtensionsDir`; for an in-memory registry, use
    `BackendSource::Registry`.

Your agent is now running. Verify by visiting:

=== "Python"

    ```
    http://localhost:8000/.well-known/agent-card.json
    ```

=== "TypeScript"

    ```
    http://localhost:8000/.well-known/agent-card.json
    ```

=== "Rust"

    ```
    http://localhost:8000/.well-known/agent-card.json
    ```

This returns the auto-generated **Agent Card** — a JSON document describing your agent's name, skills, and capabilities, all derived from your apcore module metadata.

---

## Step 2: Define a Module

If you don't have existing modules, here's the fastest way to create one:

=== "Python"

    ```python
    from apcore import Registry
    from apcore.decorator import module
    from apcore_kit.a2a import serve

    registry = Registry()

    @module(
        id="greeting.hello",
        description="Say hello to someone",
        tags=["greeting"],
        registry=registry,
    )
    def hello(name: str) -> str:
        return f"Hello, {name}! Welcome to the A2A world."

    serve(registry, name="Greeter Agent", port=8000)
    ```

=== "TypeScript"

    Install the packages this example imports directly:
    `npm install apcore-js@0.35.0 @sinclair/typebox@^0.34`.

    ```typescript
    import { Type } from "@sinclair/typebox";
    import { FunctionModule, Registry } from "apcore-js";
    import { serve } from "apcore-kit/a2a";

    const hello = new FunctionModule({
      moduleId: "greeting.hello",
      description: "Say hello to someone",
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ result: Type.String() }),
      execute: async (inputs) => ({ result: `Hello, ${inputs.name}! Welcome to the A2A world.` }),
    });

    const registry = new Registry();
    await registry.register(hello.moduleId, hello);

    serve(registry, { name: "Greeter Agent", port: 8000 });
    ```

=== "Rust"

    Add `async-trait` and `serde_json` to your dependencies. Set `APCORE_JWT_SECRET`
    to your loopback demo's HS256 secret and set `A2A_TOKEN` to a signed token
    with `sub` and `exp` before invoking the Rust server.

    ```rust
    use apcore_kit::core::{context::Context, errors::ModuleError, module::Module};
    use apcore_kit::core::{authorizer::StaticAllowlistAuthorizer, GovernedConfig, InMemoryAuditSink};
    use apcore_kit::core::registry::registry::Registry;
    use apcore_kit::a2a::{serve, APCoreA2AConfig, BackendSource, HostAuthenticator, JWTAuthenticator};
    use async_trait::async_trait;
    use serde_json::{json, Value};
    use std::sync::Arc;

    struct Hello;

    #[async_trait]
    impl Module for Hello {
        fn input_schema(&self) -> Value {
            json!({ "type": "object",
                    "properties": { "name": { "type": "string" } },
                    "required": ["name"] })
        }

        fn output_schema(&self) -> Value {
            json!({ "type": "object",
                    "properties": { "result": { "type": "string" } } })
        }

        fn description(&self) -> &str { "Say hello to someone" }

        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let name = inputs.get("name").and_then(Value::as_str).unwrap_or("world");
            Ok(json!({ "result": format!("Hello, {name}! Welcome to the A2A world.") }))
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let registry = Registry::new();
        registry.register_module("greeting.hello", Box::new(Hello))?;

        let secret = std::env::var("APCORE_JWT_SECRET")?;
        let authenticator = JWTAuthenticator::new(secret)
            .with_require_claims(vec!["sub".into(), "exp".into()]);
        let mut governance = GovernedConfig::default();
        governance.authorizer = Some(Arc::new(StaticAllowlistAuthorizer::new([
            (None, "greeting.hello".into()),
            (Some("@external".into()), "greeting.hello".into()),
        ])));
        governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));

        let config = APCoreA2AConfig {
            name: "Greeter Agent".into(),
            host: "127.0.0.1".into(),
            url: "http://localhost:8000".into(),
            governance: Some(governance),
            authenticator: Some(HostAuthenticator::new(Arc::new(authenticator))),
            ..Default::default()
        };
        serve(BackendSource::Registry(Arc::new(registry)), config).await?;
        Ok(())
    }
    ```

---

For [exact numeric fields](../concepts.md#exact-numeric-values), keep values
such as `{"order_id":"9007199254740993","amount":"1.20"}` as strings in
structured task data and results. Marked contracts require Core 0.35.1
with Kit 0.4.2.

## Step 3: Call a Remote A2A Agent

With the Greeter Agent from Step 2 running, use `A2AClient` to discover the agent
and invoke `greeting.hello`. Put `skillId` in `message.metadata`, not in the
client's separate request-level metadata argument, and pass the module arguments
in a `data` part. Expect `Result: completed` followed by the greeting from the
returned artifact.

=== "Python"

    ```python
    import asyncio
    from uuid import uuid4

    from apcore_kit.a2a import A2AClient

    async def main():
        async with A2AClient("http://localhost:8000") as client:
            card = await client.discover()
            print(f"Agent: {card['name']}, Skills: {len(card['skills'])}")

            task = await client.send_message(
                {
                    "messageId": str(uuid4()),
                    "role": "user",
                    "metadata": {"skillId": "greeting.hello"},
                    "parts": [{"kind": "data", "data": {"name": "Python"}}],
                }
            )
            state = task["status"]["state"].removeprefix("TASK_STATE_").lower()
            print(f"Result: {state}")
            if state == "completed":
                output = task["artifacts"][0]["parts"][0]["data"]
                print(output["result"])

    asyncio.run(main())
    ```

=== "TypeScript"

    ```typescript
    import { randomUUID } from "node:crypto";
    import { A2AClient } from "apcore-kit/a2a";

    const client = new A2AClient("http://localhost:8000");

    // Discover the agent
    const card = await client.discover();
    const skills = card["skills"] as unknown[];
    console.log(`Agent: ${card["name"]}, Skills: ${skills.length}`);

    const task = await client.sendMessage({
      messageId: randomUUID(),
      role: "user",
      metadata: { skillId: "greeting.hello" },
      parts: [{ kind: "data", data: { name: "TypeScript" } }],
    });
    const status = task["status"] as { state: string };
    const state = status.state.replace(/^TASK_STATE_/, "").toLowerCase();
    console.log(`Result: ${state}`);
    if (state === "completed") {
      const artifacts = task["artifacts"] as { parts: { data: { result: string } }[] }[];
      console.log(artifacts[0].parts[0].data.result);
    }

    client.close();
    ```

=== "Rust"

    Add `uuid` with `cargo add uuid --features v4`.

    ```rust
    use apcore_kit::a2a::A2AClient;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let token = std::env::var("A2A_TOKEN")?;
        let client = A2AClient::try_new(
            "http://localhost:8000", Some(format!("Bearer {token}")), None, None,
        )?;

        // Discover the agent
        let card = client.discover().await?;
        let skills = card["skills"].as_array().map_or(0, |s| s.len());
        println!("Agent: {}, Skills: {}", card["name"], skills);

        let task = client
            .send_message(
                json!({
                    "messageId": Uuid::new_v4().to_string(),
                    "role": "user",
                    "metadata": { "skillId": "greeting.hello" },
                    "parts": [{ "kind": "data", "data": { "name": "Rust" } }]
                }),
                None, // request-level metadata
                None, // context ID
            )
            .await?;
        let state = task["status"]["state"].as_str().unwrap_or("unknown");
        let state = state.strip_prefix("TASK_STATE_").unwrap_or(state).to_ascii_lowercase();
        println!("Result: {state}");
        if state == "completed" {
            let greeting = &task["artifacts"][0]["parts"][0]["data"]["result"];
            println!("{}", greeting.as_str().ok_or("missing greeting artifact")?);
        }
        Ok(())
    }
    ```

---

## Step 4: Streaming Responses

Use SSE to receive task status and artifacts as they arrive. The snippets stream
from the same Greeter Agent and handle both flat and wrapped update events.

=== "Python"

    ```python
    import asyncio
    from uuid import uuid4

    from apcore_kit.a2a import A2AClient

    async def main():
        async with A2AClient("http://localhost:8000") as client:
            async for event in client.stream_message({
                "messageId": str(uuid4()),
                "role": "user",
                "metadata": {"skillId": "greeting.hello"},
                "parts": [{"kind": "data", "data": {"name": "Python"}}],
            }):
                status = event.get("statusUpdate", event).get("status")
                artifact = event.get("artifactUpdate", event).get("artifact")
                if status:
                    print(f"Status: {status['state']}")
                if artifact:
                    print(f"Artifact: {artifact}")

    asyncio.run(main())
    ```

=== "TypeScript"

    ```typescript
    import { randomUUID } from "node:crypto";
    import { A2AClient } from "apcore-kit/a2a";

    const client = new A2AClient("http://localhost:8000");

    for await (const event of client.streamMessage({
      messageId: randomUUID(),
      role: "user",
      metadata: { skillId: "greeting.hello" },
      parts: [{ kind: "data", data: { name: "TypeScript" } }],
    })) {
      const status = ((event.statusUpdate ?? event) as { status?: { state: string } }).status;
      const artifact = ((event.artifactUpdate ?? event) as { artifact?: unknown }).artifact;
      if (status) console.log(`Status: ${status.state}`);
      if (artifact) console.log("Artifact:", JSON.stringify(artifact));
    }
    ```

=== "Rust"

    Add `futures-util` with `cargo add futures-util`.

    ```rust
    use apcore_kit::a2a::A2AClient;
    use futures_util::{pin_mut, StreamExt};
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let token = std::env::var("A2A_TOKEN")?;
        let client = A2AClient::try_new(
            "http://localhost:8000", Some(format!("Bearer {token}")), None, None,
        )?;

        let stream = client.stream_message(
            json!({
                "messageId": Uuid::new_v4().to_string(),
                "role": "user",
                "metadata": { "skillId": "greeting.hello" },
                "parts": [{ "kind": "data", "data": { "name": "Rust" } }]
            }),
            None,
            None,
        );
        pin_mut!(stream);

        while let Some(event) = stream.next().await {
            let event = event?;
            let status_event = event.get("statusUpdate").unwrap_or(&event);
            if let Some(state) = status_event["status"]["state"].as_str() {
                println!("Status: {state}");
            }
            let artifact_event = event.get("artifactUpdate").unwrap_or(&event);
            if let Some(artifact) = artifact_event.get("artifact") {
                println!("Artifact: {artifact}");
            }
        }
        Ok(())
    }
    ```

---

## Step 5: Enable Authentication

Protect your agent with JWT/Bearer authentication.

=== "Python"

    ```python
    import os
    from apcore_kit.a2a import serve
    from apcore_kit.a2a.auth import JWTAuthenticator
    from apcore_kit.toolkit import create_discovery_registry

    registry = create_discovery_registry(["./extensions"])

    auth = JWTAuthenticator(key=os.environ["APCORE_JWT_SECRET"])

    serve(
        registry,
        name="Secure Agent",
        auth=auth,
        port=8000,
    )
    ```

    Clients include the token in the `A2AClient` constructor:

    ```python
    async with A2AClient("http://localhost:8000", auth="Bearer eyJ...") as client:
        task = await client.send_message(...)
    ```

=== "TypeScript"

    ```typescript
    import { serve, JWTAuthenticator } from "apcore-kit/a2a";

    const auth = new JWTAuthenticator({ key: process.env.APCORE_JWT_SECRET! });

    serve(registry, {
      name: "Secure Agent",
      auth,
      port: 8000,
    });
    ```

    Client side:

    ```typescript
    import { A2AClient } from "apcore-kit/a2a";

    const client = new A2AClient("http://localhost:8000", { auth: "Bearer eyJ..." });
    ```

=== "Rust"

    ```rust
    use apcore_kit::a2a::{async_serve_with_auth, APCoreA2AConfig, BackendSource, JWTAuthenticator};
    use apcore_kit::core::registry::registry::Registry;
    use std::sync::Arc;

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let registry = Arc::new(Registry::new());
        // ... register modules (see Step 2 for a complete governed example) ...
        let source = BackendSource::Registry(registry);
        let config = APCoreA2AConfig {
            name: "Secure Agent".into(),
            host: "127.0.0.1".into(),
            port: 8000,
            url: "http://localhost:8000".into(),
            ..Default::default()
        };

        let auth = JWTAuthenticator::new(std::env::var("APCORE_JWT_SECRET")?);

        // Discovery and /health stay public; everything else requires a token.
        async_serve_with_auth(source, config, Some(Arc::new(auth))).await?;
        Ok(())
    }
    ```

    Client side — pass the full `Authorization` header value to `try_new`:

    ```rust
    use apcore_kit::a2a::A2AClient;

    let client = A2AClient::try_new(
        "http://localhost:8000",
        Some("Bearer eyJ...".into()),
        None, // request timeout (default 30s)
        None, // Agent Card cache TTL
    )?;
    ```

## Step 6: Serve from the command line

Launch an A2A agent without writing code.

=== "Python"

    ```bash
    apcore-a2a serve --extensions-dir ./extensions --name "CLI Agent" --port 8000
    ```

    With options:

    ```bash
    apcore-a2a serve \
      --extensions-dir ./extensions \
      --name "Production Agent" \
      --port 8080 \
      --explorer \
      --push-notifications \
      --log-level info
    ```

=== "TypeScript"

    ```bash
    npx apcore-a2a serve --extensions-dir ./extensions --name "CLI Agent" --port 8000
    ```

=== "Rust"

    ```bash
    apcore-a2a --extensions-dir ./extensions --name "CLI Agent" --port 8000
    ```

    Available flags: `--extensions-dir` (`-e`), `--name` (`-n`), `--url`, and
    `--port` (`-p`). Run `apcore-a2a --help` for details.

---

## Step 7: Embed in an Existing Web App

Get the underlying app object and mount it into your existing web framework.

=== "Python (FastAPI)"

    ```python
    from fastapi import FastAPI
    from apcore_kit.a2a import async_serve
    from apcore_kit.toolkit import create_discovery_registry

    app = FastAPI()
    registry = create_discovery_registry(["./extensions"])

    @app.on_event("startup")
    async def mount_a2a():
        a2a_app = await async_serve(registry, url="https://example.com/a2a")
        app.mount("/a2a", a2a_app)
    ```

=== "TypeScript (Express)"

    ```typescript
    import express from "express";
    import { asyncServe } from "apcore-kit/a2a";

    const outer = express();

    const a2aApp = await asyncServe(registry, { url: "https://example.com/a2a" });
    outer.use("/a2a", a2aApp);

    outer.listen(8000);
    ```

=== "Rust (axum)"

    ```rust
    use apcore_kit::a2a::{build_app_with_auth, APCoreA2AConfig, BackendSource, JWTAuthenticator};
    use apcore_kit::core::registry::registry::Registry;
    use axum::Router;
    use std::sync::Arc;

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let registry = Arc::new(Registry::new());
        // ... register modules ...
        let source = BackendSource::Registry(registry);
        let config = APCoreA2AConfig {
            host: "127.0.0.1".into(),
            port: 8000,
            url: "https://example.com/a2a".into(),
            ..Default::default()
        };
        let auth = JWTAuthenticator::new(std::env::var("APCORE_JWT_SECRET")?);

        // `build_app_with_auth` returns the A2A router (and Agent Card) without serving.
        let (a2a_router, _card) =
            build_app_with_auth(source, config, Some(Arc::new(auth))).await?;

        let outer = Router::new().nest("/a2a", a2a_router);

        let listener = tokio::net::TcpListener::bind("0.0.0.0:8000").await?;
        axum::serve(listener, outer).await?;
        Ok(())
    }
    ```

---

## Configuration Reference

### `serve()` Options

| Option | Python | TypeScript | Rust | Default | Description |
|--------|--------|------------|------|---------|-------------|
| Host | `host` | `host` | `host` | `"127.0.0.1"` (Rust config default: `"0.0.0.0"`; CLI: `"127.0.0.1"`) | Bind address |
| Port | `port` | `port` | (in `url`) | `8000` | Bind port |
| Name | `name` | `name` | `name` | From registry or `"Apcore Agent"` | Agent display name |
| Description | `description` | `description` | `description` | From registry | Agent description |
| Version | `version` | `version` | `version` | From registry | Semver version |
| URL | `url` | `url` | `url` | `http://{host}:{port}` | Public base URL (Rust derives the bind address from this) |
| Auth | `auth` | `auth` | `*_with_auth(…, auth)` | `None` | Authenticator instance |
| Storage | `task_store` | `taskStore` | `TaskStore` trait | In-memory | Task persistence backend |
| CORS | `cors_origins` | `corsOrigins` | `cors_origins` | `None` | Allowed CORS origins |
| Push | `push_notifications` | `pushNotifications` | `push_notifications: Option<PushNotificationPolicy>` | Off | Enable webhook notifications |
| Explorer | `explorer` | `explorer` | `explorer` | `false` | Enable Explorer UI |
| Metrics | `metrics` | `metrics` | — | `false` | Enable `/metrics` endpoint (Python/TS only) |
| Log Level | `log_level` | `logLevel` | — | `"info"` | Logging level |

!!! note "Rust configuration shape"
    Rust passes options as fields on `APCoreA2AConfig` (with `..Default::default()`)
    rather than keyword arguments, and there is no separate `host`/`port` — the bind
    address is parsed from `url`. Authentication is supplied through the
    `async_serve_with_auth` / `build_app_with_auth` entry points rather than a config
    field. The Rust crate does not serve a `/metrics` endpoint.

---

## What's Next?

- **Explorer UI**: Enable `explorer=True` to get an interactive browser UI at `/explorer` for testing your agent
- **Push Notifications**: Enable webhook-based task updates with the [push notification configuration](index.md)
- **Multi-Agent Workflows**: Use `A2AClient` to orchestrate multiple agents in complex pipelines
- **Custom Storage**: Implement the `TaskStore` protocol for Redis/PostgreSQL persistence
- **Detailed Design**: See the [Technical Design](index.md) for an architecture deep-dive.
- **Feature Specs**: See the [Feature Specs Overview](index.md) for implementation details.
