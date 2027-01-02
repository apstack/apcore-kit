# Python SDK changelog

## [0.4.2] - 2027-01-02

- Support exact integer and decimal strings across CLI, MCP and A2A with Core 0.35.1. Keep unmarked modules compatible with Core 0.35.0 and reject unsupported marked contracts before exposure or replacement.
- Preserve exact assertions across CLI references and composition. Require canonical array indices in local JSON Pointers.
- Report incomplete native schema exports without exposing model details.

## [0.4.1] - 2027-01-02

- Retain `x-sensitive` across CLI schema composition and references, even when another branch overrides the flag definition. Preserve positional metadata at `$ref` sites.
- Redact rejected sensitive numbers, enum values and file paths in flag and positional diagnostics. Omit instance data from local schema validation errors.
- Ignore empty segments in `--fields`. An explicitly empty list selects `{}` on object results.

## [0.4.0] - 2027-01-01

- **Migration required.** Update Health JSON readers before upgrading producers. The CLI table accepts legacy responses and omits missing latency measurements. Invalid health thresholds fail before dispatch.
- Preserve nullable boolean defaults and defaults declared beside `$ref`.
- Repeated positive and negative boolean flags use the last explicit value. Declare a schema default of `false` for handlers that require the key when the flag is omitted.
- Preserve the exact case and hyphens of schema property names in generated CLI commands.
- Preserve JSON input when a scalar or boolean flag is omitted. An absent boolean without a schema default stays absent.
- Share validation behavior across MCP structured output and Toolkit JSON verification. Reject unresolved external references and honor dialect-specific keywords.
- Align health responses with the canonical schemas. Migrate `error_calls` to `error_count`, `project_name` to `project.name` and flat counters to `summary`. Zero calls give `unknown`. Read enablement separately.
- Count failed calls once even when no error code is available. Keep independent error events out of the Health error rate.
- Connect A2A Health to executor outcomes. Enabling system modules alone registers read modules and leaves control modules opt-in.
- Limit recent errors in CLI output without changing the error count or sending an extra input to the executor.
- Preserve nullable scalar types during embedded CLI validation so explicit null defaults survive local checks.

## [0.3.1] - 2026-12-20

- Import the `module` decorator from `apcore.decorator` in `apcore_kit.cli.init_cmd`, `PythonWriter`, and the corresponding unit test, matching the narrow `apcore` 0.35.0 public surface where `apcore.module` refers to the submodule instead of the decorator function.
- Update the A2A quickstart, skill snapshot, CLI init-command docs, and CLI SRS (`AC-1`) to use `from apcore.decorator import module`.

## [0.3.0] - 2026-12-18

- Import host layers from `apcore_kit.config`, `apcore_kit.runtime`, and `apcore_kit.ops`; Core keeps the pure-memory contract and governed executor.
- Governed CLI audit records omit `redacted_inputs` / `redacted_output` and report write failures instead of silently dropping the acknowledgement.
- Cover governed store-backed approval (`verify_approval` / `consume_approval`) for stores that implement `GovernedApprovalStore`.
- Import the background task manager, task store APIs, and `TaskStoreError` from `apcore_kit.runtime`. Task execution retries require a retryable failure with a confirmed `not_executed` state.
- Import `RetryConfig` and `RetryMiddleware` from `apcore_kit.runtime`. The middleware requests another attempt only for a retryable failure with a confirmed `not_executed` state.
- Import `CircuitBreakerMiddleware`, `CircuitBreakerState`, and `CircuitBreakerOpenError` from `apcore_kit.runtime`. A half-open circuit admits one probe and releases its slot when the invocation exits or cancellation reaches the probe.
- Import `EventEmitter` and `attach_event_emitter` from `apcore_kit.runtime` to deliver registry and executor observations to in-memory subscribers.
- Use `MetricsCollector.attach_registry(registry)` to include callback failures in Prometheus output. Kit app assembly connects it when metrics are enabled and detaches it during shutdown.

## [0.2.1] - 2026-12-07

- Fix the Prometheus listener on Windows so a second listener on the same address and port fails at bind time.
- Verify the Python SDK on Windows with Python 3.11 and 3.12, including wheel installation and the MCP, A2A, and CLI entry points.
- Expand the README and update the A2A quickstart to use an explicit registry, valid message metadata, and structured inputs.

## [0.2.0] - 2026-12-07

- Rename the distribution from `apcore-surfaces` to `apcore-kit` and the import package from `apcore_surfaces` to `apcore_kit`. Component paths, extras, and the `apcore-mcp`, `apcore-a2a`, and `apcore-cli` commands keep their names.
- Add `apcore_kit.core`, which re-exports Core: every public Core module is forwarded (generated by `scripts/gen-core-forwarders.py`), so one dependency reaches the runtime without duplicating classes or registries.
- Accept Core `>=0.34.1,<0.35` instead of the exact `0.34.1` pin, so a project can also depend on Core directly without installing it twice.
- Add `core-config`, `core-discovery`, `core-events`, `core-observability`, and `core-full` extras that enable Core's optional capabilities through the Kit.

## [0.1.0] - 2026-12-04

- Combine Toolkit, MCP, A2A, and CLI in `apcore-surfaces` with Core `0.34.1`. Use extras to install the adapters, which retain the `apcore-mcp`, `apcore-a2a`, and `apcore-cli` commands.
- Support MCP 2026-07-28 alongside legacy negotiation with `mcp 2.3.0`. Add opt-in multi-round input for published tools and resources.
- Upgrade to `a2a-sdk 1.4.0`. Add extension advertising and optional enforcement of required extensions.
- Use the shared A2A Explorer for legacy and nested task stream updates. Keep bearer tokens in memory and use a placeholder when copying curl commands.
