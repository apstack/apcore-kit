# Migrate to APCore Kit

The first unified Python, Rust, and TypeScript SDKs shipped as `apcore-surfaces` `0.1.0` with Core `0.34.1`. The package was renamed to `apcore-kit` in `0.2.0`; see [Rename to APCore Kit](rename-to-apcore-kit.md) for the package and import changes. Toolkit, MCP, A2A, and CLI still share one package per language, and each language package keeps its own release version.

For Kit 0.4.1, review the [Health response migration](../reference/packages.md#health-response-migration) and [CLI input precedence](../cli/reference.md#module-execution-options).

See [Install and use APCore Kit](../getting-started.md) for Core dependencies, imports, and command usage in each language.

| Component | Python import | Rust import | TypeScript import |
| --- | --- | --- | --- |
| Toolkit | `apcore_kit.toolkit` | `apcore_kit::toolkit` | `apcore-kit/toolkit` |
| Toolkit for browsers and workers | | | `apcore-kit/toolkit/browser` |
| MCP | `apcore_kit.mcp` | `apcore_kit::mcp` | `apcore-kit/mcp` |
| A2A | `apcore_kit.a2a` | `apcore_kit::a2a` | `apcore-kit/a2a` |
| CLI | `apcore_kit.cli` | `apcore_kit::cli` | `apcore-kit/cli` |

Replace dependencies on the individual `apcore-toolkit`, `apcore-mcp`, `apcore-a2a`, and `apcore-cli` distributions with a dependency on the unified package. Select extras or features to match the components the application uses and update its lockfile.

```sh
pip install 'apcore-kit[mcp,openapi]'
cargo add apcore-kit --features a2a,openapi
npm install apcore-kit
```

The Python base package re-exports Core. Use the `toolkit` extra for authoring tools. Use the `mcp`, `a2a`, and `cli` extras for the adapters. Add `openapi` for OpenAPI proxy support where an adapter exposes it, or use `all` to enable all bundled capabilities. Rust uses features to enable the relevant adapters and executable targets. The Node package uses a required Core peer and surface-specific optional peers. The browser Toolkit export provides the runtime-neutral API for bundlers.

To preserve the old Rust Toolkit defaults, enable `http-proxy` and `device-auth`. The base unified crate leaves both features off. Enable `prometheus-server` when the application hosts a metrics server through Toolkit.

The command names `apcore-mcp`, `apcore-a2a`, and `apcore-cli` carry over. Install each replacement in a fresh virtual environment or command prefix to prevent the old and new packages from competing for the same executable. For example:

```sh
cargo install apcore-kit --locked --features mcp-host --bin apcore-mcp
npm exec --package apcore-kit -- apcore-mcp --help
```

The Node CLI can use `keytar` as an optional peer. If an installation uses the system keyring, install `keytar` in that Node environment. File-based credential storage requires an explicit configuration choice.

The A2A Explorer asks for the bearer token again after a reload. Copied curl commands use `YOUR_TOKEN` as a placeholder. To roll back an application, restore its prior dependency declarations and lockfile, then reinstall the historical packages into its previous environment.

## Protocol SDK versions

| Language | MCP | A2A |
| --- | --- | --- |
| Python | `mcp 2.3.0` | `a2a-sdk 1.4.0` |
| TypeScript | `@modelcontextprotocol/server 2.4.0` and `@modelcontextprotocol/sdk 1.32.2` for legacy API compatibility | `@a2a-js/sdk 1.3.0` |
| Rust | `rmcp 3.12.1` on the current protocol path | `a2a-lf 0.4.3` for A2A 1.0 types |

MCP stdio and Streamable HTTP accept the `2026-07-28` revision without an initialization handshake. Clients using earlier revisions still negotiate with `initialize`. Hosts can enable [multi-round input](../mcp/index.md) for published tools and resources. The adapter collects input and then dispatches through Core's usual validation, ACL, and approval. APCore's durable approval workflow remains available.

Python A2A applications can advertise `extensions` and enable `validate_required_extensions` on `serve`, `async_serve`, or the server factory. TypeScript exposes `validateInputModes` and a configurable `pushNotificationStore`. Rust servers support A2A 1.0 JSON-RPC task streaming and subscriptions to active tasks. Rust clients can use `A2AClient::new(url).with_v1_json_rpc()` and `subscribe_to_task(task_id)`. Rust hosts can enable A2A 1.0 webhook delivery with `PushNotificationPolicy` or the CLI flag `--push-notification-origin`.

In Python A2A 0.1.0, a typed Core pending approval produces `TASK_STATE_INPUT_REQUIRED`. The A2A response has no public approval ID or scoped resume credential, so clients cannot complete that approval through the A2A task response. Use the [MCP scoped approval workflow](../mcp/configuration.md) when clients need to poll and resume an approval.

- [Toolkit](../toolkit/index.md)
- [MCP](../mcp/index.md)
- [A2A](../a2a/index.md)
- [CLI](../cli/index.md)

See [Release and verify the SDKs](releasing.md) for single-language and coordinated releases.
