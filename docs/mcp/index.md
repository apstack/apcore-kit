<div align="center">
  <img src="./assets/apcore-mcp-logo.svg" alt="MCP logo" width="200"/>
</div>

# MCP

**Expose your APCore modules to AI clients as Model Context Protocol tools — and to
OpenAI-compatible function callers from the same registry.**

The MCP surface in `apcore-kit` reads what your modules already declare (schemas, descriptions, annotations)
and serves it as a standards-compliant MCP server: `stdio` for desktop clients,
Streamable HTTP or SSE for remote ones. No changes to your modules, and no second copy of
your validation or approval logic.

```
┌──────────────────┐
│  django-apcore   │  ← your APCore project (unchanged)
│  nestjs-apcore   │
│  fastapi-apcore  │
└────────┬─────────┘
         │ registry
         ▼
┌──────────────────┐
│    apcore-mcp    │  ← install and point it at the registry
└───┬──────────┬───┘
    │          │
    ▼          ▼
  MCP        OpenAI
 Server       Tools
```

**Use MCP when** the caller is an AI application — Claude Desktop, Cursor, Windsurf, or
your own agent loop — that manages its own conversation and approval UX. Compare with
[A2A](../a2a/index.md) and the [CLI](../cli/index.md) in
[Choose your surface](../choose-surface.md).

---

## Install

=== "Python"

    ```bash
    pip install 'apcore-kit[mcp]'
    ```

    Requires Python 3.11+ and Core 0.34.1.

=== "TypeScript"

    ```bash
    npm install apcore-kit
    ```

    Requires Node.js 20.10+ and Core 0.34.1.

=== "Rust"

    ```bash
    cargo add apcore-kit --features mcp
    # or install the server binary
    cargo install apcore-kit --locked --features mcp --bin apcore-mcp
    ```

    Requires Rust 1.88+ and Core 0.34.1.

## Startup

### Zero-code, from the command line

=== "Python"

    ```bash
    # stdio — the default for desktop clients
    apcore-mcp --extensions-dir ./extensions

    # Streamable HTTP with the Explorer UI
    apcore-mcp --extensions-dir ./extensions \
      --transport streamable-http --port 8000 --explorer --allow-execute
    ```

=== "TypeScript"

    ```bash
    npm exec -- apcore-mcp --extensions-dir ./extensions
    npm exec -- apcore-mcp --extensions-dir ./extensions \
      --transport streamable-http --port 8000 --explorer --allow-execute
    ```

=== "Rust"

    ```bash
    # The standalone Rust binary serves OpenAPI backends and rejects --extensions-dir.
    apcore-mcp --from-openapi ./openapi.yaml
    ```

    To serve native Rust modules, build the server in code (next section).

With `--explorer`, open `http://127.0.0.1:8000/explorer/` to browse and invoke tools.

### Programmatic

The `APCoreMCP` object is one entry point for serving, exporting, and configuring.

=== "Python"

    ```python
    from apcore_kit.mcp import APCoreMCP

    mcp = APCoreMCP("./extensions")        # discovers modules automatically

    mcp.serve()                            # stdio
    # mcp.serve(transport="streamable-http", port=8000, explorer=True)

    tools = mcp.to_openai_tools()           # OpenAI function-calling definitions
    ```

=== "TypeScript"

    ```typescript
    import { APCoreMCP } from "apcore-kit/mcp";

    const mcp = new APCoreMCP("./extensions");

    await mcp.serve();
    // await mcp.serve({ transport: "streamable-http", port: 8000, explorer: true });

    const tools = mcp.toOpenaiTools();
    ```

=== "Rust"

    ```rust
    use apcore_kit::mcp::APCoreMCP;

    let mcp = APCoreMCP::builder()
        .backend(executor)                 // Arc<Executor> from your APCore instance
        .build()?;

    mcp.serve()?;                          // spawns its own Tokio runtime
    let tools = mcp.to_openai_tools(false, true)?;   // (embed_annotations, strict)
    ```

Python and TypeScript default to strict OpenAI schemas. Rust takes `strict` explicitly.

!!! tip "Start from a working example"
    Each SDK ships runnable demos: `python/examples/mcp`, `typescript/examples/mcp`, and
    `rust/examples/mcp`. The Python one includes a binding-only demo where plain business
    code is exposed with no apcore imports at all.

## Connect a client

Add the server to your MCP client configuration. Use an **absolute** path for the
extensions directory.

```json
{
  "mcpServers": {
    "apcore": {
      "command": "apcore-mcp",
      "args": ["--extensions-dir", "/absolute/path/to/extensions"]
    }
  }
}
```

For Cursor, Claude Code, and Windsurf, put the same block in the project's `.mcp.json`.
For Rust OpenAPI backends, replace the arguments with
`["--from-openapi", "/absolute/path/to/openapi.yaml"]`.

## What you get

- **Tools from modules** — `module_id` becomes the tool name verbatim (dots included);
  `display.mcp.alias` overrides it per module.
- **Schema fidelity** — MCP input schemas preserve optionality, nullability, defaults,
  references, and free-form objects; OpenAI strict projection is a separate path.
- **Annotations as hints** — `readonly`, `destructive`, `idempotent`, and friends map to
  `ToolAnnotations`.
- **Governance unchanged** — every call runs through the Core executor, so ACL, approval,
  and audit behave exactly as they do in code. JWT identities bridge to apcore ACL.
- **Long-running work** — the async task bridge turns minutes-long modules into
  submit/status/cancel meta-tools, and multi-round input is available for tools that need
  more information before dispatch.
- **OpenAPI backends** — point the server at an OpenAPI 3.0/3.1 document and every
  operation becomes a tool proxied over HTTP, with no APCore project required.
- **Explorer UI** — a browser console for schemas and manual calls, for development only.

## Mapping

| apcore concept | MCP | OpenAI |
| --- | --- | --- |
| `module_id` | Tool name, verbatim (`image.resize`); `display.mcp.alias` overrides | `name` (dash-normalized: `image-resize`) |
| `description` | Tool description | `description` |
| `input_schema` | `inputSchema` | `parameters` |
| `annotations` | `ToolAnnotations` hints | Optional description suffixes |
| `metadata` | `_meta` fields | — |

## Documentation map

| I want to… | Read |
| --- | --- |
| Serve modules to Claude Desktop in five minutes | [MCP quickstart](getting-started.md) |
| Configure transports, auth, exposure | [Configuration](configuration.md) |
| Understand the request pipeline | [Execution Router](features/execution-router.md) |
| Add approval or JWT auth | [Approval Handler](features/approval-handler.md), [JWT Authenticator](features/jwt-authenticator.md) |
| Serve an OpenAPI document | [OpenAPI Backend](features/openapi-backend.md) |
| Export OpenAI tool definitions | [OpenAI Converter](features/openai-converter.md) |
| Read the design record | [Technical Design](tech-design-apcore-mcp.md), [SRS](srs-apcore-mcp.md) |

The full feature list is in the [Feature Map](features/overview.md).

## Related

| Project | Description |
| --- | --- |
| [apcore](https://apcore.apstack.org/) | Runtime, specification, and SDKs |
| [A2A](../a2a/index.md) | Agent-to-Agent protocol adapter |
| [CLI](../cli/index.md) | Modules as command-line tools |
| [Toolkit](../toolkit/index.md) | Shared scanners, schema extraction, and formatters |

## License

Apache-2.0. See the [LICENSE](https://github.com/apstack/apcore-kit/blob/main/LICENSE).
