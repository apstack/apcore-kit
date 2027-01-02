# TypeScript SDK changelog

## [0.4.2] - 2027-01-02

- Support exact integer and decimal strings across CLI, MCP and A2A with Core 0.35.1. Keep unmarked modules compatible with Core 0.35.0 and reject unsupported marked contracts before exposure or replacement.
- Preserve exact assertions across CLI references and composition. Require canonical array indices in local JSON Pointers.
- Require a schema parse error when probing unsupported assertion versions.

## [0.4.1] - 2027-01-02

- Await asynchronous parser writers. Keep the module error code and exit mapping for invalid sensitive enum flags. Preserve sensitivity across composition branches and references.
- Add `runCli`'s optional `adaptStatus` to classify complete business results before `--fields`. Existing `adapt` callbacks keep receiving projected results. Move status checks that depend on omitted fields to `adaptStatus`. Keep the 0.4.0 empty-selector behavior for legacy adapters and honor prototype serializers. Preserve audit recovery on serialization failure and return undelivered fail-open warnings as `auditDiagnostic` without changing stdout or the exit status.
- Add opt-in `flagNaming: "kebab-case"` on `EmbeddedCliOptions` and `CommandMapping` (exported `FlagNaming` type) with explicit `flags` precedence, early collision/reserved-flag validation, and consistent `--help` and JSON discovery output.
- Scope `<group> --help` JSON discovery to descendant commands and resolve `help <command>` in `runCli`.
- Preserve parser error codes while redacting sensitive numeric and enum arguments, including `$ref` sites. Harden `selectFields` against prototype keys, treat `--fields ""` as an empty selection except with legacy `adapt` alone, honor `exitCodes.CLI_OUTPUT_INVALID` and handle non-serializable error details.
- Add `examples/schema/verify.mjs` for CI artifact and stale-file verification.

## [0.4.0] - 2027-01-01

- Report the package version for `apcore-mcp --version` and retain `--version <value>` for the server version.
- **Migration required.** Update Health JSON readers before upgrading producers. The CLI table accepts legacy responses and omits missing latency measurements. Invalid health thresholds fail before dispatch.
- Preserve nullable boolean defaults and defaults declared beside `$ref`.
- Repeated positive and negative boolean flags use the last explicit value. Declare a schema default of `false` for handlers that require the key when the flag is omitted.
- Preserve JSON input when a scalar or boolean flag is omitted. An absent boolean without a schema default stays absent.
- Share validation behavior across MCP structured output and Toolkit JSON verification. Reject unresolved external references and honor dialect-specific keywords.
- Preserve embedded CLI documentation links and man pages. Route built-in ACL, pipeline and completion output through host writers.
- Add command mappings, isolated invocation state and the single-request `runCli` API to `apcore-kit/cli/embedded`. Use `builtins: false` to remove built-in commands.
- Add the Node-only `apcore-kit/schema` compiler with optional Ajv and esbuild peers, incremental builds, standalone ES modules and artifact verification.
- Align health responses with the canonical schemas. Migrate `error_calls` to `error_count`, `project_name` to `project.name` and flat counters to `summary`. Zero calls give `unknown`. Read enablement separately.
- Count failed calls once even when no error code is available. Keep independent error events out of the Health error rate.
- Connect A2A Health to executor outcomes. Enabling system modules alone registers read modules and leaves control modules opt-in.
- Limit recent errors in CLI output without changing the error count or sending an extra input to the executor.
- Enable `apcli health` in embedded programs with Health registered. Route results and errors through host writers.
- Keep distinct flags such as `--useCache` and `--use-cache` independent when Commander normalizes their names.

## [0.3.0] - 2026-12-18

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
