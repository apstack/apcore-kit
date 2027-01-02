---
description: "Getting-started guide for the MCP surface: install apcore-kit in Python/TypeScript/Rust and launch an MCP server from an extensions directory via zero-code CLI or programmatic API."
---

# MCP quickstart

This guide installs the MCP surface of `apcore-kit` and the `apcore-mcp` command, launches a server in front of your modules, and
connects an MCP client. Python, TypeScript, and Rust are covered side by side.

## 1. Installation

Install the MCP adapter from `apcore-kit`. See the [SDK installation guide](../getting-started.md) for Core and import names.

=== "Python"

    ```bash
    pip install 'apcore-kit[mcp]'
    ```

=== "TypeScript"

    ```bash
    npm install apcore-kit
    ```

=== "Rust"

    ```bash
    cargo add apcore-kit --features mcp
    ```

## 2. Zero-Code CLI Usage

If you have an `extensions/` directory containing your apcore modules, you can launch an MCP server immediately without writing any code.

=== "Python"

    ```bash
    # stdio (default for desktop clients like Claude)
    apcore-mcp --extensions-dir ./extensions

    # HTTP with governed authorization, durable audit and the Tool Explorer UI
    apcore-mcp --extensions-dir ./extensions \
               --transport streamable-http \
               --port 8000 \
               --acl-file ./acl.yaml \
               --audit-file ./audit.jsonl \
               --explorer --allow-execute
    ```

    Supply a JWT verification key through `APCORE_JWT_SECRET`, `--jwt-key-file`, or `--jwt-secret`. HTTP and SSE require authenticated requests with `sub` and `exp` claims.

=== "TypeScript"

    ```bash
    # stdio (default)
    npx apcore-mcp --extensions-dir ./extensions

    # HTTP with governed authorization, durable audit and the Tool Explorer UI
    npx apcore-mcp --extensions-dir ./extensions \
                   --transport streamable-http \
                   --port 8000 \
                   --acl-file ./acl.yaml \
                   --audit-file ./audit.jsonl \
                   --explorer --allow-execute
    ```

    Supply a JWT verification key through `APCORE_JWT_SECRET`, `--jwt-key-file`, or `--jwt-secret`. HTTP and SSE require authenticated requests with `sub` and `exp` claims.

=== "Rust"

    The standalone Rust binary serves OpenAPI backends and rejects `--extensions-dir`.
    For native Rust modules, use the compiled host in [Programmatic Usage](#3-programmatic-usage).

    ```bash
    cargo install apcore-kit --locked --features mcp-host --bin apcore-mcp

    # stdio (default)
    apcore-mcp --from-openapi ./openapi.yaml

    # HTTP with governed authorization and durable audit
    # APCORE_JWT_SECRET must contain at least 32 bytes for HS256.
    apcore-mcp --from-openapi ./openapi.yaml --transport streamable-http --port 8000 \
      --acl-file ./acl.yaml --audit-file ./mcp-audit.jsonl
    ```

    Send `Authorization: Bearer <token>` on MCP requests. If you enable the Rust Tool Explorer, its requests also require a signed token.

Once running in HTTP mode with `--explorer`, visit `http://127.0.0.1:8000/explorer/` to browse and test your tools.

## 3. Programmatic Usage

Integrate the MCP surface directly into your application. The `APCoreMCP` class is the recommended entry point — one object, all capabilities.

=== "Python"

    ```python
    from apcore_kit.mcp import APCoreMCP

    # One line setup — auto-discovers all modules
    # Tool outputs default to raw JSON. To format as Markdown, pass
    # `output_formatter=to_markdown` from the bundled Toolkit (see below).
    mcp = APCoreMCP("./extensions")

    # Launch as MCP Server
    mcp.serve()

    # Or with HTTP + Explorer UI
    mcp.serve(transport="streamable-http", port=8000, explorer=True)

    # Or convert to OpenAI tool definitions
    tools = mcp.to_openai_tools()
    # response = openai.chat.completions.create(tools=tools, ...)

    # Opt into Markdown formatting
    from apcore_kit.toolkit import to_markdown
    mcp = APCoreMCP("./extensions", output_formatter=to_markdown)
    ```

    You can also pass an existing Registry or Executor:

    ```python
    from apcore_kit.mcp import APCoreMCP
    from apcore_kit.toolkit import create_discovery_registry

    registry = create_discovery_registry(["./extensions"])
    mcp = APCoreMCP(registry, name="my-server", tags=["public"])
    ```

    <details>
    <summary>Function-based API (still supported)</summary>

    ```python
    from apcore_kit.mcp import serve, to_openai_tools
    from apcore_kit.toolkit import create_discovery_registry

    registry = create_discovery_registry(["./extensions"])

    serve(registry, transport="stdio")
    tools = to_openai_tools(registry)
    ```
    </details>

=== "TypeScript"

    ```typescript
    import { APCoreMCP } from "apcore-kit/mcp";

    // One line setup — auto-discovers all modules
    // Tool outputs default to raw JSON; pass an `outputFormatter` for custom formatting.
    const mcp = new APCoreMCP("./extensions");

    // Launch as MCP Server
    await mcp.serve();

    // Or convert to OpenAI tool definitions
    const tools = mcp.toOpenaiTools();
    ```

    You can also pass an existing Registry or Executor:

    ```typescript
    import { APCoreMCP } from "apcore-kit/mcp";
    import { createDiscoveryRegistry } from "apcore-kit/toolkit";

    const registry = await createDiscoveryRegistry(["./extensions"]);
    const mcp = new APCoreMCP(registry, { name: "my-server", tags: ["public"] });
    ```

    <details>
    <summary>Function-based API (still supported)</summary>

    ```typescript
    import { serve, toOpenaiTools } from "apcore-kit/mcp";
    import { createDiscoveryRegistry } from "apcore-kit/toolkit";

    const registry = await createDiscoveryRegistry(["./extensions"]);

    await serve(registry, { transport: "stdio" });
    const tools = toOpenaiTools(registry);
    ```
    </details>

=== "Rust"

    ```rust
    use std::sync::Arc;
    use apcore_kit::core::Registry;
    use apcore_kit::mcp::APCoreMCP;

    let registry = Arc::new(Registry::new());
    // ... register modules ...
    let mcp = APCoreMCP::builder()
        .backend(registry)
        .build()?;

    // Local stdio.
    mcp.serve()?;
    ```

    Enable `mcp-openai` to call `mcp.to_openai_tools(false, true)` without starting a server.
    For HTTP serving, supply `GovernedConfig` with `.governance(...)` on a registry backend and
    register an authenticator with `.authenticator(...)`. A prebuilt executor carries its own
    governance configuration.

    With the Core `macros` feature, register a compiled pack in your `APCore`
    instance and pass its executor to MCP:

    ```rust
    // NOTES is a ModulePack built from compiled #[apcore::module] declarations.
    NOTES.register(&core)?;
    let mcp = APCoreMCP::builder().backend(core.executor_arc()).build()?;
    mcp.serve()?;
    ```

    See the [Core Golden Path](https://github.com/apstack/apcore/blob/main/examples/rust/golden-path/verify.rs)
    for the pack declaration, plus execution with approval and policy enabled.

    You can also pass an existing Registry or Executor:

    ```rust
    use std::sync::Arc;
    use apcore::registry::registry::Registry;
    use apcore_kit::mcp::APCoreMCP;

    let registry = Arc::new(Registry::new());
    // ... register modules ...
    let mcp = APCoreMCP::builder()
        .backend(registry)
        .name("my-server")
        .tags(vec!["public".into()])
        .build()?;
    ```

For tools with [exact numeric fields](../concepts.md#exact-numeric-values),
send `"arguments": {"amount":"1.20"}` in `tools/call`. Preserve the string
when reading structured results. Marked input or output schemas require
Core 0.35.1 with Kit 0.4.2.

## 4. MCP Client Configuration

To use your tools in desktop AI applications, add the `apcore-mcp` command to their configuration files.

### Claude Desktop

Add this to `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):

=== "Python"

    ```json
    {
      "mcpServers": {
        "apcore": {
          "command": "apcore-mcp",
          "args": ["--extensions-dir", "/absolute/path/to/your/extensions"]
        }
      }
    }
    ```

=== "TypeScript"

    ```json
    {
      "mcpServers": {
        "apcore": {
          "command": "npx",
          "args": ["apcore-mcp", "--extensions-dir", "/absolute/path/to/your/extensions"]
        }
      }
    }
    ```

=== "Rust"

    ```json
    {
      "mcpServers": {
        "apcore": {
          "command": "apcore-mcp",
          "args": ["--from-openapi", "/absolute/path/to/openapi.yaml"]
        }
      }
    }
    ```

### Cursor / Claude Code / Windsurf

Add a `.mcp.json` or equivalent in your project root:

```json
{
  "mcpServers": {
    "apcore": {
      "command": "apcore-mcp",
      "args": ["--extensions-dir", "./extensions"]
    }
  }
}
```

## Next steps

- [Configuration](configuration.md) — every CLI flag and Config Bus key.
- [Feature Map](index.md) — the components behind the server.
- [Approval Handler](index.md) — human-in-the-loop for sensitive tools.
- [JWT Authenticator](index.md) — remote access bridged to apcore identity.
- [Troubleshooting](../troubleshooting.md) — clients that connect but see no tools.
