# Changelog

## SDK changelogs

- [Python](python/CHANGELOG.md)
- [Rust](rust/CHANGELOG.md)
- [TypeScript](typescript/CHANGELOG.md)

## [0.4.2] - 2027-01-02

- Support exact integer and decimal strings across CLI, MCP and A2A with Core 0.35.1. Keep unmarked modules compatible with Core 0.35.0 and reject unsupported marked contracts before exposure or replacement.
- Preserve exact assertions across CLI references and composition. Require canonical array indices in local JSON Pointers.
- Honor descriptor version hints on both Rust MCP dispatch paths. Report incomplete Python model exports and tighten TypeScript and Rust runtime probes.

## [0.4.1] - 2027-01-02

APCore Kit 0.4.1 supports Core 0.35.x across Python, TypeScript and Rust.

- Keep sensitive fields private in CLI argument diagnostics across references
  and composed schemas. Redact invalid file paths in Python.
- Skip empty segments in `--fields`. An empty selection on an object returns
  `{}`. For compatibility, TypeScript `runCli` passes the full result to a
  legacy `adapt` callback for `--fields=""` when `adaptStatus` is absent.
- **TypeScript host migration.** Move business status checks to `adaptStatus`
  to classify the full result before projection. Keep output formatting in
  `adapt`. Preserve prototype serializers and non-enumerable fields.
- Preserve audit recovery if output adaptation fails. A successful `fail_open`
  call retains its output and status even when stderr fails. The host can read
  the undelivered warning from `auditDiagnostic`.
- Await asynchronous parser output, preserve validation error codes and
  honor `exitCodes.CLI_OUTPUT_INVALID`. Restrict field selection to own properties.
- Add optional `flagNaming: "kebab-case"` with explicit flag overrides and
  collision checks. Scope group help and resolve nested help commands.
- Document CI verification of generated validators and stale files with
  `verifyArtifacts` in the TypeScript Schema Compiler example.

## [0.4.0] - 2027-01-01

APCore Kit 0.4.0 targets Core 0.35.x across Python, TypeScript and Rust.

- **Health migration.** Upgrade readers before producers. Read project metadata from
  `project`, aggregate counts from `summary` and failed calls from `error_count`.
  A module without observations reports `unknown`. Check enablement separately.
  The CLI table reads both response shapes. JSON preserves the host response.
- Count failed calls once, independently of error events. A2A connects Health to
  the serving executor when it registers system modules. The system module flag
  enables read modules by default. Control modules require explicit host enablement.
- Apply schema defaults before JSON input and explicit CLI flags. Omitted optional
  booleans without defaults stay absent. Nullable booleans preserve a declared
  `null`. A default at a `$ref` site takes precedence over the referenced default.
  The last explicit positive or negative flag wins.
- Run `apcore-mcp --version` to check the installed SDK version. Pass a value
  to `--version` to set the server version.
- Validate MCP structured output and Toolkit JSON files with shared local schema
  rules. Reject unresolved external references and respect dialect-specific keywords.
- Add the TypeScript [schema compiler](docs/layers/schema-compiler.md)
  and [embedded CLI](docs/cli/embedded.md) with command mappings, isolated requests, `runCli`
  and host-routed Health output. Add schema-aware file verification in Rust
  through `JSONVerifier::with_schema`.

See the [Health migration guide](docs/reference/packages.md#health-response-migration)
and [CLI input precedence](docs/cli/reference.md#module-execution-options).

## [0.3.0] - 2026-12-18

- Target the paired **APCore 0.35 / APCore Kit 0.3** generation across Python,
  TypeScript, and Rust.
- Add the `config`, `runtime`, and `ops` host layers: YAML/ENV configuration,
  the official ACL two-phase `Authorizer`, async tasks, resilience guards
  (`CircuitBreakerGuard`, `OuterRetryDriver`), in-memory events, managed
  reload, system modules, metrics, logging, and usage export.
- Retire the editable execution chain across all three SDKs. The
  `*Middleware` classes (`CircuitBreakerMiddleware`, `RetryMiddleware`,
  `LoggingMiddleware`, `MetricsMiddleware`, `ObsLoggingMiddleware`,
  `UsageMiddleware`), `builtin_middleware_factories`,
  `MiddlewareFactoryRegistry`, the typed `mcp.pipeline` compiler, and
  `register_step_type` are retired with no compatibility shim on any public
  SDK surface: `apcore_kit.runtime`, `apcore-kit/runtime`,
  `apcore_kit::runtime`, and the `ops` packages expose only the remaining
  state/configuration vocabulary and typed extensions. Use Core's Step 8
  `AdmissionGuard`, Step 9 `ResourceFactory` / `UnitOfWorkFactory`, and
  Step 11 `OutcomeObserver` extensions instead.
- Reject a declared `mcp.pipeline`, `pipeline`, `middleware`, or
  `mcp.middleware` key at App and MCP startup with `CONFIG_INVALID`,
  including an empty array or `null`. Namespace defaults alone do not fail
  startup.
- Add the `app` composition layer (`create_app` / `createApp` / `AppBuilder`)
  that wires opted-in host layers without creating `config <-> runtime` or
  `ops <-> toolkit` dependency edges.
- Refocus `toolkit` on authoring and file loading: shared `openai_strict`,
  file `SchemaLoader` / `FileRefResolver` delegating cycle and depth checks to
  Core, bounded directory discovery, and a deduplicated `BindingLoader` with
  metadata-only and direct-registration entry points.
- Converge retired pipeline/middleware keys on one cross-SDK rule: any
  declared value fails fast with `CONFIG_INVALID`, a prebuilt `Executor`
  takes precedence with a structured warning, and remote surfaces use
  Governed Assembly Mode.
- Gate the MCP OpenAI converter behind an independent `mcp/openai` /
  `mcp-openai` entry point so transport-only startup does not pull `toolkit`.
- Retire `core-*` passthrough extras and features, the Rust `notify-types` pin,
  the Python Core forwarding shims for migrated subsystems, and external A2A
  webhook subscribers.
- Adopt Python layer extras, TypeScript Option B optional peer dependencies,
  and Rust feature-gated authoring dependencies for strict install isolation.
- Route MCP, CLI, and A2A ACL inputs through the official `ACLAuthorizer`
  and Core Governed Assembly Mode in Python, TypeScript, and Rust. Supplied
  ACLs are no longer attached through the legacy `set_acl` bridge.
- Add Rust `GovernedStorageBackedApprovalHandler` and document the matching
  Python/TypeScript governed store-backed verify/consume path.
- Drop `redacted_inputs` / `redacted_output` from the governed CLI audit sink
  and report write failures, so host payload objects such as datetimes no
  longer turn a successful call into `AUDIT_POST_COMMIT_FAILED`.
- Own the 16 host configuration, ACL, binding, metadata, and system-module
  schemas, plus the migrated conformance fixtures and the canonical binding
  YAML document. Added cross-language schema-structure tests for the moved
  contracts.

## [0.2.1] - 2026-12-07

- Fix Windows address reuse in the Python Prometheus listener so a second listener on the same address and port fails at bind time.
- Reduce Rust CLI stack usage by allocating sandbox output buffers on the heap.
- Add Windows CI coverage for all three SDKs, including package verification.
- Expand SDK READMEs, refresh the documentation homepage and links, and fix the A2A quickstart for Python, Rust, and TypeScript, including streaming examples.

## [0.2.0] - 2026-12-07

- Rename the package from `apcore-surfaces` to `apcore-kit` in all three registries; the Python module becomes `apcore_kit`.
- Re-export Core as `core` in every language, so a single dependency reaches both the runtime and the adapters.
- Accept Core `>=0.34.1,<0.35` instead of an exact pin, so framework adapters and the Kit can share one Core.
- Keep the Toolkit, MCP, A2A, and CLI component names, extras, features, and command names unchanged.

## Documentation

- Reorganise the documentation portal around a single entry path: install and first run,
  how the surfaces work, how to choose one, and a glossary.
- Add a cross-surface reference for packages and imports, plus a troubleshooting and FAQ
  page.
- Give every surface an overview page for orientation and a separate reference page where
  one is needed (CLI command reference).
- Point links at the unified repository, the APStack organisation, and the current
  documentation site.

## Repository changes

- Consolidate the Toolkit, MCP, A2A, and CLI repositories, with shared conformance fixtures and one source for A2A Explorer.
- Gate every SDK source tree with `apdev-rs check-chars` in the `Source characters` workflow, and keep the one test fixture that holds CJK text in escape form.
- Verify each language release against its selected downstream consumers and record its archive digests and registry results.

The [migration guide](docs/migration/unified-sdk.md) maps earlier package names and installation commands. The [original repositories](migration/sources.tsv) contain earlier changes.
