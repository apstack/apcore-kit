---
description: "Transport Manager feature spec: configures and runs stdio, streamable-http, and deprecated SSE transports, managing host/port binding plus graceful SIGINT/SIGTERM server lifecycle shutdown."
---

# Transport Manager

> **Historical 0.2.x reference.** This document predates the APCore 0.35 / APCore Kit 0.3 architecture split. It is retained for migration context and may describe retired APIs, configuration keys, or package paths. For current behavior, use the [Core 0.35 & Kit 0.3 Migration Guide](https://apcore-kit.apstack.org/migration/core-0.35-kit-0.3/) and the current specifications under `docs/spec/`.


> Feature spec for code-forge implementation planning.
> Source: extracted from docs/mcp/tech-design-apcore-mcp.md
> Created: 2026-04-06

## Purpose

The Transport Manager handles the configuration and execution of the communication layer between the MCP client and the apcore-mcp server. It abstracts the differences between standard input/output (stdio), local network (SSE/HTTP), and cloud-hosted transports, allowing the same MCP logic to run in any environment.

## Scope

**Included:**
- Setup and execution of `stdio` transport (stdin/stdout).
- Setup and execution of `streamable-http` transport (Starlette/FastAPI-based).
- Support for deprecated `SSE` (Server-Sent Events) transport for backward compatibility.
- Configuration of host, port, and network bind addresses.
- Management of server lifecycle (startup, blocking wait, graceful shutdown).
- Routing of transport events (e.g., connection lost) to the server.

**Excluded:**
- Implementation of the protocol messages (handled by MCP SDK).
- Encryption or SSL termination (typically handled by a reverse proxy or the host application).

## Core Responsibilities

1. **Transport Factory** — Creates the appropriate transport instance (stdio, HTTP, SSE) based on user configuration.
2. **Server Lifecycle** — Provides a high-level `run()` method that starts the server, binds it to the transport, and blocks until shutdown signals are received.
3. **Graceful Shutdown** — Handles SIGINT and SIGTERM signals to ensure the server shuts down and closes connections cleanly without data loss or leaking processes.
4. **Environment Bridge** — Normalizes differences between synchronous stdio (process-bound) and asynchronous HTTP (network-bound) environments.

## Interfaces

### Inputs
- **Transport Type** (CLI/Public API) — Choice of `stdio`, `streamable-http`, or `sse`.
- **Host/Port** (Public API) — Bind configuration for network transports.
- **MCP Server Instance** (MCPServerFactory) — The configured logic instance to bind to.

### Outputs
- **Transport Instance** (MCP SDK) — The low-level transport object used by the MCP SDK.
- **Server Process** (OS) — The running server listening for client messages.

### Dependencies
- **MCP Python SDK** — Provides the `StdioServerTransport` and `HttpServerTransport` base classes.
- **Starlette / Uvicorn** — Used for hosting HTTP and SSE transports.

## Data Flow

```mermaid
graph TD
    A[Transport Configuration] --> B[TransportManager]
    B --> C{Transport Type?}
    C -- stdio --> D[StdioServerTransport]
    C -- http --> E[Starlette App]
    E --> F[MCPServer.handle_sse]
    B --> G[MCPServer.run]
    G --> H[Wait for SIGINT/SIGTERM]
    H --> I[Shutdown Transport]
    I --> J[Exit Server]
```

## Key Behaviors

### stdio (Process-Bound)
The transport manager configures the server to read from `sys.stdin` and write to `sys.stdout`. It monitors the stdin pipe and initiates shutdown if the parent process (the MCP client) closes the pipe or terminates.

### Streamable HTTP (Network-Bound)
The transport manager constructs a Starlette ASGI application that hosts the MCP protocol. It mounts the necessary routes (e.g., `/sse`, `/messages`) and manages the Uvicorn event loop to handle concurrent client connections.

### SIGINT/SIGTERM Handling
The manager installs signal handlers that trigger an internal shutdown event. This ensures that even in a blocking `run()` call, the server can exit gracefully when a Ctrl+C or a container stop signal is received.

## Constraints

- **Port Conflict**: Must handle and report "Address already in use" errors gracefully.
- **stdio Restrictions**: While using stdio, the manager must prevent any other library (like `logging` or print statements) from writing to `stdout`, as this would corrupt the MCP protocol stream.
- **Language Runtime Version**: Network transports require an async-capable runtime in each language:
  - Python: ≥ 3.11
  - TypeScript: Node ≥ 18
  - Rust: ≥ 1.75 with Tokio runtime

## Error Handling

- **Bind Failure**: Raises `OSError` if the requested port cannot be bound.
- **Transport Error**: Catches and logs transport-level errors (e.g., malformed HTTP headers) without crashing the server process.

## Notes

- `streamable-http` is the modern, recommended network transport, replacing the legacy `sse` transport.
- For embedded use (e.g., within a larger FastAPI app), the manager yields an ASGI app rather than running its own Uvicorn instance.
- On stdio and initialized Streamable HTTP sessions, `notifications/cancelled` signals the matching call's execution token. See [Execution Router cancellation handling](execution-router.md#cancellation-handling).

---

## Contract: TransportManager.run_stdio

### Inputs
- server: Server, required — configured MCP Server instance from MCPServerFactory
- init_options: InitializationOptions, required — server identity and capabilities

### Errors
- IOError — when stdin/stdout is not available or pipe breaks
- No explicit bind errors (stdio is process-bound)

### Returns
- Returns `None` in Python after the stdio connection closes and session cleanup runs.
- Per-language method names: Python `run_stdio`, TypeScript `runStdio`, Rust `run_stdio`. All three SDKs implement this transport.
- At end of input, Python tears down the MCP session, TypeScript closes its SDK transport and drains tracked work, and Rust drains requests already in flight. Use an explicit cancellation notification to signal an individual call while the connection is open.

### Properties
- async: true
- thread_safe: false
- pure: false
- idempotent: false
- handles_sigterm: true

---

## Contract: TransportManager.run_streamable_http

### Inputs
- server: Server, required — configured MCP Server instance
- init_options: InitializationOptions, required
- host: str, optional, default="127.0.0.1" — bind address; must be non-empty
- port: int, optional, default=8000, validates[1–65535], reject_with=ValueError
- extra_routes: list[Route|Mount] | None, optional — additional Starlette routes
- middleware: list[tuple[type, dict]] | None, optional — ASGI middleware stack

### Errors
- ValueError — when host is empty or port is outside 1–65535
- OSError — when port is already in use (Address already in use)
- Transport-level errors (malformed HTTP headers) are caught and logged without crashing

### Returns
- On success: None — blocks until SIGINT or SIGTERM; available in all three SDKs (Python, TypeScript, Rust).
- Per-language method names: Python `run_streamable_http`, TypeScript `runStreamableHttp`, Rust `run_streamable_http`.
- A companion async-context-manager builder is also exposed for embedding inside an existing ASGI app: Python `build_streamable_http_app(server, init_options, extra_routes, middleware)`, TypeScript `buildStreamableHttpApp(...)`, Rust `build_streamable_http_app(...)`. The builder yields the ASGI/Router app without binding a port; the caller hosts it in their own runtime.
- Graceful teardown is signal-driven: SIGINT/SIGTERM handlers installed inside this method initiate the orderly shutdown path. There is no separate `shutdown()` method.

### Properties
- async: true
- thread_safe: true
- pure: false
- idempotent: false
- handles_sigterm: true

---

## Contract: TransportManager.run_sse

### Inputs
- server: Server, required — configured MCP Server instance
- init_options: InitializationOptions, required
- host: str, optional, default="127.0.0.1" — bind address; must be non-empty
- port: int, optional, default=8000, validates[1–65535], reject_with=ValueError
- extra_routes: list[Route|Mount] | None, optional — additional Starlette routes
- middleware: list[tuple[type, dict]] | None, optional — ASGI middleware stack

### Errors
- ValueError — when host is empty or port is outside 1–65535
- OSError — when port is already in use (Address already in use)
- Transport-level errors are caught and logged without crashing

### Returns
- On success: None — blocks until SIGINT or SIGTERM; available in all three SDKs.
- Per-language method names: Python `run_sse`, TypeScript `runSse`, Rust `run_sse`.
- A companion async-context-manager builder is also exposed: Python `build_sse_app(server, init_options, extra_routes, middleware)`, TypeScript `buildSseApp(...)`, Rust `build_sse_app(...)`.
- **Status:** Deprecated since 0.13.0 in favor of `run_streamable_http` but still supported for backward compatibility with legacy MCP clients. Will be removed in a future major release; new integrations SHOULD use `run_streamable_http`.
- Graceful teardown is signal-driven: SIGINT/SIGTERM handlers installed inside this method initiate the orderly shutdown path. There is no separate `shutdown()` method.

### Properties
- async: true
- thread_safe: true
- pure: false
- idempotent: false
- handles_sigterm: true

---

## Contract: TransportManager.set_async_task_bridge

TM-4 transport-disconnect cancellation forwarding (0.14.0). Per-language method names: Python `set_async_task_bridge(bridge)`, TypeScript `setAsyncTaskBridge(bridge)`, Rust `set_cancel_handler(handler)` (with companion `notify_cancel(session_id)` since 0.13.0). All three SDKs share the contract below.

The bridge can tag submissions with the transport-owned session ID as `session_key`. The teardown hook calls `bridge.cancel_session_tasks(session_id)` for session-bound background tasks. The server wires this when an `AsyncTaskBridge` is present. Python and TypeScript run this cleanup on stdio and Streamable HTTP session teardown, and Rust runs the hook on stdio and legacy SSE teardown. TypeScript detaches background tasks when it evicts an idle HTTP session to free capacity.

### Inputs
- bridge: AsyncTaskBridge, required, validates[not_null], reject_with=TypeError(code=INVALID_ARG)
  - Python type: `apcore_kit.mcp.adapters.AsyncTaskBridge`
  - TypeScript type: `AsyncTaskBridge` from `apcore-mcp/adapters`
  - Rust equivalent: `Arc<dyn CancelHandler>` accepted by `set_cancel_handler`
- The bridge must implement `cancel_session_tasks(session_id: str) -> None` (or language-equivalent)

### Errors
- TypeError(code=INVALID_ARG) — bridge is None / null / `Option::None`
- No exceptions raised on overwrite — replacing an existing bridge is allowed (idempotent setter); a debug log line is emitted noting the replacement

### Returns
- On success: None / void / `()`
- Installs the session teardown hook for background tasks.

### Properties
- async: false
- thread_safe: true
- pure: false
- idempotent: true
