# Rust SDK changelog

## [0.4.2] - 2027-01-02

- Support exact integer and decimal strings across CLI, MCP and A2A with Core 0.35.1. Keep unmarked modules compatible with Core 0.35.0 and reject unsupported marked contracts before exposure or replacement.
- Preserve exact assertions across CLI references and composition. Require canonical array indices in local JSON Pointers.
- Check capability advertisement and schema parse errors at startup. Honor the descriptor version hint on both MCP dispatch paths.

## [0.4.1] - 2027-01-02

- Retain sensitivity across composed properties, even if later branches override the flag definition.
- Validate sensitive enum flags and positional arguments without echoing raw values or choices. Preserve sensitivity and positional metadata at CLI `$ref` sites.

## [0.4.0] - 2027-01-01

- Report the package version for `apcore-mcp --version` and retain `--version <value>` for the server version.
- **Migration required.** Update Health JSON readers before upgrading producers. The CLI table accepts legacy responses and omits missing latency measurements. Invalid health thresholds fail before dispatch.
- Preserve nullable boolean defaults and defaults declared beside `$ref`.
- Repeated positive and negative boolean flags use the last explicit value. Declare a schema default of `false` for handlers that require the key when the flag is omitted.
- Preserve JSON input when a scalar or boolean flag is omitted. An absent boolean without a schema default stays absent.
- Share validation behavior across MCP structured output and Toolkit JSON verification. Reject unresolved external references and honor dialect-specific keywords.
- Add `JSONVerifier::with_schema` for optional file validation.
- Align health responses with the canonical schemas. Migrate `error_calls` to `error_count`, `project_name` to `project.name` and flat counters to `summary`. Zero calls give `unknown`. Read enablement separately.
- Count failed calls once even when no error code is available. Keep independent error events out of the Health error rate.
- Connect A2A Health to executor outcomes. Enabling system modules alone registers read modules and leaves control modules opt-in.
- Limit recent errors in CLI output without changing the error count or sending an extra input to the executor.

## [0.3.0] - 2026-12-18

- Import host layers from `apcore_kit::config`, `apcore_kit::runtime`, and `apcore_kit::ops`; Core keeps the pure-memory contract and governed executor.
- Add `GovernedStorageBackedApprovalHandler` for Core's governed verify/consume contract over a scoped `ApprovalStore`.
- MCP network serving requires a governed executor, a non-permissive authorizer, a fail-closed audit sink, and mandatory authentication.
- Use `apcore_kit::runtime::{RetryConfig, RetryMiddleware, RETRY_COUNT_BASE}` for retry middleware. A retry request requires a retryable failure confirmed to have stopped before dispatch.
- Use `apcore_kit::runtime` for circuit breaker middleware and its error constructor. Half-open probes are matched to their invocation and released when that invocation exits.
- Use `apcore_kit::runtime` for the background task manager, fallible async task stores, and task retention. MCP uses the same manager for admission, cancellation, and shutdown. Stored task records can still be read from the earlier Kit format with RFC 3339 timestamps.
- Use `apcore_kit::runtime` for in-memory event delivery, retry, dead letters, and subscription removal. Connect Core with `attach_registry_observer` and `attach_executor_observer`. The optional `ops::platform_notify` adapter retains histogram-backed health events when both host layers are enabled.
- MCP error-history middleware uses Core's bounded in-memory collector and preserves per-module and total retention limits. Ops metrics keep timings separate across concurrent calls in one trace.

## [0.2.1] - 2026-12-07

- Move sandbox output buffers to the heap to prevent CLI stack overflows, even on dispatch paths that do not use the sandbox.
- Verify Rust tests and crate packaging on Windows; share a portable `math.add` fixture between the CLI end-to-end and ACL tests.
- Expand the README and update the A2A quickstart examples to interoperate with Python and TypeScript agents.

## [0.2.0] - 2026-12-07

- Rename the crate from `apcore-surfaces` to `apcore-kit`. Module paths, features, and the `apcore-mcp`, `apcore-a2a`, and `apcore-cli` binaries keep their names.
- Re-export Core as `apcore_kit::core`. A crate that depends on the Kit alone can use Core without adding `apcore` to its manifest; `#[apcore_kit::core::module]` takes `crate = ::apcore_kit::core` unless `apcore` is also a direct dependency.
- Accept `apcore >=0.34.1, <0.35` instead of the exact `0.34.1` pin, so a project can also depend on Core directly without resolving two copies.
- Add `core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-macros`, `core-observability`, `core-sys-modules`, and `core-full` features that enable Core capabilities through the Kit.

## [0.1.1] - 2026-12-05

- Package the shared A2A Explorer HTML and conformance fixtures in the Rust crate. The packaged SDK can now build with the `a2a` feature.
- Reject a crate missing the Explorer asset during packaging, including when Cargo verifies only the default features.
- Verify that the crate contains the exact shared conformance files before recording a release artifact.

## [0.1.0] - 2026-12-04

- Combine Toolkit, MCP, A2A, and CLI in `apcore-surfaces` with Core `0.34.1`. Use Cargo features to enable the adapters and their existing command names.
- Support MCP 2026-07-28 with `rmcp 3.12.1` alongside legacy negotiation. Add opt-in multi-round input for published tools and resources.
- Use `a2a-lf 0.4.3` for A2A 1.0 types, and support task streaming, subscriptions, and opt-in webhook delivery.
- Use the shared A2A Explorer for legacy and nested task stream updates. Keep bearer tokens in memory and use a placeholder when copying curl commands.
