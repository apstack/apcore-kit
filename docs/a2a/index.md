<div align="center">
  <img src="./assets/apcore-a2a-logo.svg" alt="A2A logo" width="200"/>
</div>

# A2A

**Serve your APCore modules as an A2A 1.0 agent: a discovery Agent Card, skills generated
from module metadata, and the full task lifecycle — without hand-written JSON-RPC.**

The A2A surface in `apcore-kit` reads your registry and publishes it over the
[Agent-to-Agent protocol](https://google.github.io/A2A/). Another agent can discover your
capabilities, invoke them, stream progress, cancel work, and receive webhook updates.
There is also a client, so your service can call other agents with the same types.

**Use A2A when** the caller is another agent or another product's agent runtime that
discovers capabilities over HTTP. Compare with [MCP](../mcp/index.md) and the
[CLI](../cli/index.md) in [Choose your surface](../choose-surface.md).

---

## Install

=== "Python"

    ```bash
    pip install 'apcore-kit[a2a]'
    ```

    Requires Python 3.11+ and Core 0.34.1.

=== "TypeScript"

    ```bash
    npm install apcore-kit
    ```

    Requires Node.js 20.10+ and Core 0.34.1.

=== "Rust"

    ```bash
    cargo add apcore-kit --features a2a
    cargo install apcore-kit --locked --features a2a --bin apcore-a2a
    ```

    Requires Rust 1.88+ and Core 0.34.1.

## Serve an agent

=== "Python"

    ```python
    from apcore import Registry
    from apcore_kit.a2a import serve

    registry = Registry(extensions_dir="./extensions")
    registry.discover()

    serve(registry, name="My Agent", port=8000)   # blocks until shutdown
    ```

=== "TypeScript"

    ```typescript
    import { Registry } from "apcore-js/full";
    import { serve } from "apcore-kit/a2a";

    const registry = new Registry({ extensionsDir: "./extensions" });
    await registry.discover();

    serve(registry, { name: "My Agent", port: 8000 });
    ```

=== "Rust"

    ```rust
    use apcore_kit::a2a::{serve, APCoreA2AConfig, BackendSource};

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        let config = APCoreA2AConfig {
            name: "My Agent".into(),
            url: "http://0.0.0.0:8000".into(),   // bind address comes from `url`
            ..Default::default()
        };
        serve(BackendSource::ExtensionsDir("./extensions".into()), config).await?;
        Ok(())
    }
    ```

The agent is now discoverable at `http://localhost:8000/.well-known/agent-card.json`
(with `/.well-known/agent.json` as an alias for 0.3 clients).

### From the command line

```bash
# Python / TypeScript
apcore-a2a serve --extensions-dir ./extensions --name "CLI Agent" --port 8000

# Rust
apcore-a2a --extensions-dir ./extensions --name "CLI Agent" --port 8000
```

Add `--explorer` for the browser UI and `--push-notifications` to enable webhook
delivery.

## Call another agent

=== "Python"

    ```python
    import asyncio
    from apcore_kit.a2a import A2AClient

    async def main():
        async with A2AClient("http://remote-agent:8000") as client:
            card = await client.discover()
            print(f"{card['name']} exposes {len(card['skills'])} skills")

            task = await client.send_message(
                {"role": "user", "parts": [{"text": "Hello, how can you help?"}]},
                metadata={"skillId": "general.chat"},
            )
            print(task["status"]["state"])

    asyncio.run(main())
    ```

=== "TypeScript"

    ```typescript
    import { A2AClient } from "apcore-kit/a2a";

    const client = new A2AClient("http://remote-agent:8000");

    const card = await client.discover();
    console.log(card.name);

    const task = await client.sendMessage(
      { role: "user", parts: [{ text: "Hello, how can you help?" }] },
      { metadata: { skillId: "general.chat" } },
    );
    console.log(task.status.state);

    client.close();
    ```

=== "Rust"

    ```rust
    use apcore_kit::a2a::A2AClient;
    use serde_json::json;

    let client = A2AClient::new("http://remote-agent:8000");

    // `metadata.skillId` selects the module; structured inputs go in a `data` part.
    let task = client
        .send_message(
            json!({
                "messageId": "m1",
                "role": "ROLE_USER",
                "parts": [{ "text": "Hello, how can you help?" }]
            }),
            Some(json!({ "skillId": "general.chat" })),
            None, // optional contextId
        )
        .await?;
    println!("{}", task["status"]["state"]);
    ```

## What you get

- **Agent Card from metadata** — name, capabilities, and skills derived from the registry;
  `metadata["display"]["a2a"]` overrides surface-facing fields per skill.
- **One module, one skill** — schemas, examples, and descriptions carry over unchanged.
- **Full task lifecycle** — `submitted`, `working`, `completed`, `failed`, `canceled`,
  `input-required`, plus cooperative cancellation.
- **Streaming and push** — `message/stream` over SSE with status and artifact updates;
  webhook notifications with retry for out-of-band progress.
- **Governance inherited** — ACL and approval come from Core; JWT/Bearer identities bridge
  to apcore's identity system. The public Agent Card only advertises skills an anonymous
  caller may invoke without approval.
- **OpenAPI backends** — point the adapter at an OpenAPI 3.0/3.1 document and each
  operation becomes a skill proxied over HTTP.
- **Explorer and ops** — a browser UI for testing skills, plus `/health` and `/metrics`.
- **Pluggable storage** — swap the in-memory task store for Redis or PostgreSQL through the
  `TaskStore` protocol.

## Mapping

| A2A concept | apcore |
| --- | --- |
| Agent Card | Derived from registry configuration |
| Skill `id` | `module_id` |
| Skill name | `metadata["display"]["a2a"]["alias"]` or humanized `module_id` |
| Skill description | `metadata["display"]["a2a"]["description"]` or `description` |
| Skill tags | `metadata["display"]["tags"]` or `tags` |
| Task | Governed execution of a module call |
| Streaming | Executor streaming wrapped in SSE events |
| Security | apcore identity context |

## Documentation map

| I want to… | Read |
| --- | --- |
| Serve and call an agent in five minutes | [A2A quickstart](getting-started.md) |
| Understand skills and card visibility | [Adapters](features/adapters.md) |
| Stream progress to callers | [Streaming](features/streaming.md) |
| Send webhook updates | [Push Notifications](features/push-notifications.md) |
| Protect the agent | [Auth](features/auth.md) |
| Serve an OpenAPI document | [OpenAPI Backend](features/openapi-backend.md) |
| Deploy and observe | [Ops](features/ops.md) |
| Read the design record | [Technical Design](spec/tech-design.md), [SRS](spec/srs.md) |

The full feature list is in the [Feature Map](features/overview.md).

## Related

| Project | Description |
| --- | --- |
| [apcore](https://apcore.apstack.org/) | Runtime, specification, and SDKs |
| [MCP](../mcp/index.md) | Model Context Protocol and OpenAI tools |
| [CLI](../cli/index.md) | Modules as command-line tools |
| [Toolkit](../toolkit/index.md) | Shared scanners, schema extraction, and formatters |

## License

Apache-2.0. See the [LICENSE](https://github.com/apstack/apcore-kit/blob/main/LICENSE).
