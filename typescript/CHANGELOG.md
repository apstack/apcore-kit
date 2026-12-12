# TypeScript SDK changelog

## [0.3.0-rc.0] - 2026-12-12

- Import host layers from `apcore-kit/config`, `apcore-kit/runtime`, and `apcore-kit/ops`; Core keeps the pure-memory contract and governed executor.
- Network MCP/A2A serving requires a governed executor, a non-permissive authorizer, a fail-closed audit sink, and mandatory authentication.
- Connect Core registry and executor observations to Kit runtime events with `attachEventEmitter`.
- Use Kit Ops for Prometheus metrics and histogram-backed health events. `PlatformNotifyMiddleware` is an optional host adapter for `apcore.health.*` notifications.

## [0.2.1] - 2026-12-07

- Add Windows CI coverage for the TypeScript SDK and packed npm consumers.
- Expand the README and correct the A2A quickstart to send a message ID, message-level skill metadata, and a typed data part.

## [0.2.0] - 2026-12-07

- Rename the package from `apcore-surfaces` to `apcore-kit`. The root, `/toolkit`, `/toolkit/browser`, `/mcp`, `/a2a`, and `/cli` entries keep their exports, so only the package specifier changes.
- Add `apcore-kit/core` and `apcore-kit/core/{full,config,discovery,sys-modules,events,observability,compiler,context-keys}`, which re-export `apcore-js` and keep its portable/Node export conditions.
- Accept `apcore-js` `^0.34.1` instead of the exact `0.34.1` pin, so a project can also depend on Core directly without installing it twice.

## [0.1.0] - 2026-12-04

- Combine Toolkit, MCP, A2A, and CLI in `apcore-surfaces` with Core `0.34.1`. Expose component subpaths and retain the `apcore-mcp`, `apcore-a2a`, and `apcore-cli` commands.
- Support MCP 2026-07-28 and opt-in multi-round input for published tools and resources. Use `@modelcontextprotocol/server 2.4.0` for the current protocol and `@modelcontextprotocol/sdk 1.32.2` for legacy compatibility.
- Upgrade to `@a2a-js/sdk 1.3.0`, with input mode validation and a configurable push notification store. Use the shared A2A Explorer for legacy and nested task stream updates.
- Wrap CLI help and module listings to terminal width. Use `display.cli.summary` in command listings and show the full description in module help.
