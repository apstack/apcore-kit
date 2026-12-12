# Examples

Runnable demos of **apcore-mcp** (Rust) with the Tool Explorer UI.

```
examples/
├── mcp-server/
│   ├── main.rs          # Unified launcher (registers modules, starts server)
│   └── modules.rs       # 3 example apcore modules
└── README.md
```

## Quick Start

Set `APCORE_JWT_SECRET` to an HS256 secret of at least 32 bytes and use your test issuer to issue a JWT with `sub`, `exp`, and a `roles` claim containing `demo`. Save the following as `acl.yaml`.

```yaml
default_effect: deny
rules:
  - callers: ["@external"]
    targets: ["text.echo", "math.calc", "greeting"]
    effect: allow
    conditions:
      roles: [demo]
```

```bash
# From the Rust SDK directory (rust/ in the checkout)
APCORE_MCP_ACL_FILE=./acl.yaml APCORE_MCP_AUDIT_FILE=./mcp-audit.jsonl \
  cargo run --features mcp-host --example mcp-server
```

The server serves `/explorer` and `/mcp` to authenticated requests. Set `MCP_BEARER_TOKEN` to the issued token for the cURL commands below.

## Example Modules

| Module | Description | Tags |
|--------|-------------|------|
| `text.echo` | Echo input text back, optionally converting to uppercase | text, utility |
| `math.calc` | Basic arithmetic: add, subtract, multiply, divide | math, utility |
| `greeting` | Personalized greeting in different styles (friendly, formal, pirate) | text, fun |

These modules mirror the Python examples in `python/examples/mcp/extensions/` and illustrate how to:

1. Implement the `apcore::Module` trait in Rust
2. Register modules with a `Registry` and create an `Executor`
3. Expose them as MCP tools via `APCoreMCP` builder
4. Enable the Explorer UI for interactive testing
5. Verify JWT callers and record governed invocations in a JSONL audit file

## Testing with cURL

```bash
# Health check
curl http://localhost:8000/health

# List tools
curl -X POST http://localhost:8000/mcp \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BEARER_TOKEN" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}'

# Call text.echo
curl -X POST http://localhost:8000/mcp \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BEARER_TOKEN" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"text.echo","arguments":{"text":"hello","uppercase":true}}}'

# Call math.calc
curl -X POST http://localhost:8000/mcp \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BEARER_TOKEN" \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"math.calc","arguments":{"a":10,"b":3,"op":"mul"}}}'

# Call greeting
curl -X POST http://localhost:8000/mcp \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BEARER_TOKEN" \
  -d '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"greeting","arguments":{"name":"World","style":"pirate"}}}'
```

## Architecture

```rust
let registry = Registry::new();
registry.register("text.echo", Box::new(TextEcho), descriptor)?;

let mcp = APCoreMCP::builder()
    .backend(Arc::new(registry))
    .governance(governance)
    .authenticator(jwt_authenticator)
    .transport("streamable-http")
    .port(8000)
    .include_explorer(true)
    .allow_execute(true)
    .build()?;

mcp.serve()?;
```

The examples build `governance` from the Kit ACL and a durable JSONL audit sink. They use the host JWT configuration for `jwt_authenticator`.

---

## Scenario coverage (cross-language)

| Scenario | Python | TypeScript | Rust |
|---|---|---|---|
| `mcp-server` (default unified demo) | ✓ | ✓ | ✓ — `cargo run --features mcp-host --example mcp-server` |
| `extensions/` (modules grouped per-file, registered as a sweep) | ✓ | ✓ | ✓ — `cargo run --features mcp-host --example extensions` |
| `binding_demo/` (`.binding.yaml`-driven, zero-code-intrusion modules) | ✓ | ✓ | ✓ — `cargo run --features mcp-host --example binding_demo` |

### `extensions/`

Each module lives in its own logical unit (`text.echo`, `math.calc`,
`greeting`) inside `examples/extensions/modules.rs`. The launcher
(`main.rs`) calls `register_all(&registry)` to enumerate them all in a
single sweep.

Python's equivalent (`extensions_dir="./examples/extensions"`) walks
the filesystem via apcore's directory discoverer. The Rust port uses
explicit enumeration for dependency-light startup; production code with
many modules should register a `Discoverer` impl on the Registry
instead of enumerating in-process.

### `binding_demo/`

Plain business logic in `myapp.rs` (no apcore imports), bound to MCP
tools via `extensions/*.binding.yaml`. The launcher loads YAML metadata
through `apcore-toolkit::BindingLoader` and registers a hand-written
Module trait impl per binding's `target` string.

Rust differs from Python here: Python uses runtime reflection
(`importlib`) to dispatch `myapp:convert_temperature` at call time, so
no per-binding wrapper is needed. Rust has no reflection, so each
binding's `target` is matched in `module_for_target()` and dispatched
through a thin `Module` impl that delegates to the plain function. The
binding YAML still drives metadata (description, tags, annotations).

Cross-reference: the equivalent Python examples are in
`python/examples/mcp/{extensions,binding_demo}/` and the TypeScript ones in
`typescript/examples/mcp/{extensions,binding_demo}/`. [B-006, B-007]
