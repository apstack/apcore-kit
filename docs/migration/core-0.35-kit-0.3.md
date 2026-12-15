---
description: "Migration guide from APCore 0.34.x + APCore Kit 0.2.x to APCore 0.35.0 + APCore Kit 0.3.0: resolvable prerelease pairing, bridge release order, compilable 3-language import mappings, Option B npm install guidance, validation host checklists, and framework adapter dispositions."
---

# Migrating to APCore 0.35 & APCore Kit 0.3

This guide explains how to migrate applications, libraries, and framework adapters from **`apcore 0.34.x` + `apcore-kit 0.2.x`** to **`apcore 0.35.0` + `apcore-kit 0.3.0`**.

For the normative target architecture, acyclic consumer-to-dependency DAG, Option B npm install isolation contract, and schema/fixture ledger, see the [APCore Kit 0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) and the sibling [`apcore` 0.35 Core Contracts](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-core-contracts.md) and [`apcore` 0.35 Migration Ledger](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-migration-ledger.md).

---

## 1. Version Pairing and Candidate Verification

APStack applies the governance exit to the `0.35.0` / `0.3.0` implementation and its paired candidates. The release sequence verifies those candidates, pilot cutover, and lockfile rollback before stable publication. [Core governance exit decision](https://apcore.apstack.org/spec/legacy-compatibility-exit/)

### 1.1 Resolvable Version Requirements Across Registries

Prerelease candidates (`0.3.0-rc.*` / `0.3.0rc*`) MUST declare prerelease-compatible Core bounds so clean consumers can resolve the paired Core candidate from PyPI, npm, and crates.io:

| Stage | Python (PyPI / PEP 440) | TypeScript (npm) | Rust (crates.io) |
| --- | --- | --- | --- |
| **Current Baseline (`0.2.1`)** | `apcore-kit==0.2.1`<br>`apcore>=0.34.1,<0.35` | `apcore-kit@0.2.1`<br>`apcore-js: ^0.34.1` | `apcore-kit = "0.2.1"`<br>`apcore = ">=0.34.1, <0.35"` |
| **Paired Release Candidate** | `apcore-kit==0.3.0rc0`<br>`apcore>=0.35.0rc0,<0.36` | `apcore-kit@0.3.0-rc.0` (`next`)<br>`apcore-js: >=0.35.0-rc.0 <0.36.0` | `apcore-kit = "0.3.0-rc.0"`<br>`apcore = ">=0.35.0-rc.0, <0.36.0"` |
| **Target Stable (`0.3.0`)** | `apcore-kit==0.3.0`<br>`apcore>=0.35.0,<0.36` | `apcore-kit@0.3.0` (`latest`)<br>`apcore-js: ^0.35.0` | `apcore-kit = "0.3.0"`<br>`apcore = ">=0.35.0, <0.36.0"` |
| **Core `1.0.0` Freeze** | `apcore>=1.0,<2` | `apcore-js: ^1.0.0` | `apcore = ">=1.0.0, <2.0.0"` |

#### Installing Pinned Paired Prerelease Candidates & Rolling Back

Published package manifests declare the compatibility ranges above, while validation host pilots MUST pin **both** exact Core and Kit candidate versions so rollback verification tests a reproducible artifact pair:

=== "Python"

    ```bash
    # Install an exact paired candidate pair (select only the extras you use)
    uv pip install --pre 'apcore==0.35.0rc0' 'apcore-kit[config,runtime]==0.3.0rc0'

    # Roll back to pinned 0.2.1 / 0.34.1 lockfile
    git checkout -- pyproject.toml uv.lock && uv sync --locked
    ```

=== "TypeScript"

    ```bash
    # Install and persist an exact paired candidate pair (avoid moving dist-tags in pilots) plus needed optional peers
    pnpm add --save-exact apcore-js@0.35.0-rc.0 apcore-kit@0.3.0-rc.0 && pnpm add js-yaml

    # Roll back to pinned 0.2.1 / 0.34.1 lockfile
    git checkout -- package.json pnpm-lock.yaml && pnpm install --frozen-lockfile
    ```

=== "Rust"

    ```bash
    # Pin an exact Core + Kit prerelease pair with native features (no core-* passthroughs)
    cargo add apcore@=0.35.0-rc.0 --no-default-features
    cargo add apcore-kit@=0.3.0-rc.0 --no-default-features --features config,runtime

    # Roll back to pinned 0.2.1 / 0.34.1 lockfile
    git checkout -- Cargo.toml Cargo.lock && cargo test --locked
    ```

### 1.2 Execution Sequence

1. **Core candidate (`0.35.0-rc.0` / `0.35.0rc0`)**. Verify typed assembly, two-phase authorization, nine-field single-use approval binding, audit recovery, registry generation and leases, and the six Phase 1 fixtures on the governed pipeline. Publish the verified Core candidate.
2. **Kit candidate (`0.3.0-rc.0` / `0.3.0rc0`)**. Refresh the official Core locks and verify Kit's config, runtime, ops, app, toolkit, MCP, A2A, and CLI surfaces against the published Core. Verify import isolation and the wheel, tarball, and crate profiles. Publish the verified Kit candidate.
3. **Host cutover and rollback**. Install the exact pinned pair in the four [validation host archetypes](#5-validation-host-archetype-checklists). Verify governance and audit behavior, and restore the previous `0.34.x` / `0.2.x` pair from its lockfiles.
4. **Stable release (`0.35.0` / `0.3.0`)**. Require green SDK suites, packaging checks, host acceptance, and rollback evidence. Record size, memory, and hot-path baselines.
5. **Core `1.0.0` freeze**. Require at least two paired `0.35.x` / `0.3.x` candidate cycles, complete behavioral gate coverage from `C-1` through `C-5`, and successful artifact and host validation.

For the Core candidate build, set the Core repository's `APCORE_KIT_CONFORMANCE_REF` to the reviewed Kit bridge source commit. The Core package workflows check their installed archives and governed examples against that Kit source. The default Kit `main` ref works once it contains the bridge source. A ref that still resolves to Kit `0.2.1` carries Core `0.34.x` dependency requirements and cannot validate the `0.35` candidate.

Publish the Core candidate to the three registries before refreshing Kit's `python/uv.lock`, `typescript/pnpm-lock.yaml`, and `rust/Cargo.lock`. Confirm that each lock resolves the intended Core prerelease from its registry, then run Kit's locked build and release preparation. An offline smoke test using a Core archive or a local dependency override is useful for testing the implementation. The release checks require a registry-resolved dependency and the candidate artifacts used by the host pilots.

Kit release preparation for `0.3.0-rc.0` checks that all three locks resolve exactly Core `0.35.0-rc.0` (`0.35.0rc0` on PyPI) with registry-provided hashes or integrity metadata.

---

## 2. Old-to-New Import and Export Mapping

Every old import below is verified against shipped `apcore 0.34.1` / `apcore-js 0.34.1` / `apcore-kit 0.2.1` exports, and every target example uses exact value and `import type` syntax.

### 2.1 Subsystems Migrated from Core (`apcore` / `apcore-js`) to Kit (`apcore-kit`)

| Subsystem | Language | Shipped Old Import (`0.34.1` / `0.2.1`) | Target New Import (`0.35.0` / `0.3.0`) | Notes |
| --- | --- | --- | --- | --- |
| **`Config` Bus** | Python<br>TypeScript<br>Rust | `from apcore.config import Config`<br>`import { Config } from "apcore-js/config";`<br>`use apcore::config::Config;` | `from apcore_kit.config import Config`<br>`import { Config } from "apcore-kit/config";`<br>`use apcore_kit::config::Config;` | Replaces `apcore_kit.core.config` and `apcore-kit/core/config` |
| **Official `ACL` Rule Engine** | Python<br>TypeScript<br>Rust | `from apcore import ACL, ACLRule`<br>`import { ACL } from "apcore-js";`<br>`import type { ACLRule } from "apcore-js";`<br>`use apcore::acl::{ACL, ACLRule};` | `from apcore_kit.config import ACL, ACLRule`<br>`import { ACL } from "apcore-kit/config";`<br>`import type { ACLRule } from "apcore-kit/config";`<br>`use apcore_kit::config::acl::{ACL, ACLRule};` | Wrap the rule engine in Kit's `ACLAuthorizer` for Core's two-phase authorization. `ACLRule` is a TypeScript interface (`import type`). |
| **Typed `mcp.pipeline` Compiler** | Python<br>TypeScript<br>Rust | `from apcore.pipeline_config import build_strategy_from_config`<br>`import { buildStrategyFromConfig } from "apcore-js";`<br>`use apcore::pipeline_config::build_strategy_from_config;` | **Removed** (no replacement) | Core owns one fixed 11-step governed pipeline. Configure behaviour with typed extensions: `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, `OutcomeObserver`, `Authorizer`, `ApprovalHandler`, `AuditSink`. A declared `mcp.pipeline` or `pipeline` key fails startup with `CONFIG_INVALID`. |
| **Declarative YAML Middleware Registry** | Rust | `use apcore::middleware::yaml_config::{MiddlewareChainConfig, MiddlewareConfig, MiddlewareFactory};` | **Removed** (no replacement) | `MiddlewareFactoryRegistry`, `MiddlewareChainConfig`, `MiddlewareConfig`, `MiddlewareFactory`, and `register_builtin_middleware_factories` are retired. A declared `middleware` or `mcp.middleware` key, including an empty array or `null`, fails startup with `CONFIG_INVALID`. |
| **`AsyncTaskManager`** | Python<br>TypeScript<br>Rust | `from apcore import AsyncTaskManager`<br>`import { AsyncTaskManager } from "apcore-js/full";`<br>`use apcore::async_task::AsyncTaskManager;` | `from apcore_kit.runtime import AsyncTaskManager`<br>`import { AsyncTaskManager } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::AsyncTaskManager;` | In `0.34.1`, TS `AsyncTaskManager` is exported from `"apcore-js/full"` (not root `"apcore-js"`) |
| **Resilience & Logging Middleware** | Python<br>TypeScript<br>Rust | `from apcore.middleware import CircuitBreakerMiddleware, RetryConfig, RetryMiddleware, LoggingMiddleware`<br>`import { CircuitBreakerMiddleware, RetryMiddleware, LoggingMiddleware } from "apcore-js";`<br>`use apcore::middleware::{CircuitBreakerMiddleware, LoggingMiddleware, RetryConfig, RetryMiddleware};` | `from apcore_kit.runtime import CircuitBreakerGuard, OuterRetryConfig, OuterRetryDriver`<br>`from apcore_kit.ops import LoggingObserver`<br>`import { CircuitBreakerGuard, OuterRetryDriver } from "apcore-kit/runtime";`<br>`import { LoggingObserver } from "apcore-kit/ops";`<br>`use apcore_kit::runtime::{CircuitBreakerGuard, CircuitBreakerGuardConfig, OuterRetryConfig, OuterRetryDriver};`<br>`use apcore_kit::ops::LoggingObserver;` | `*Middleware` classes are retired. `CircuitBreakerGuard` is a Step 8 `AdmissionGuard`; `OuterRetryDriver` runs outside the execution chain and only redispatches outcomes that are safe to retry; `LoggingObserver` is a Step 11 read-only `OutcomeObserver`. Python has no `CircuitBreakerGuardConfig` type and passes keyword options to `CircuitBreakerGuard`. |
| **Minimal In-Memory `EventEmitter`** | Python<br>TypeScript<br>Rust | `from apcore.events import EventEmitter`<br>`import { EventEmitter } from "apcore-js/events";`<br>`use apcore::events::EventEmitter;` | `from apcore_kit.runtime.events import EventEmitter`<br>`import { EventEmitter } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::events::EventEmitter;` | In-memory only; webhook subscribers and duplicate event circuit breaker are retired |
| **Managed Reload (`ModuleReloader`)** | Python<br>TypeScript<br>Rust | `from apcore.registry.hot_reload_drain import run_managed_drain`<br>`import { Registry } from "apcore-js/full";` *(calling `registry.reload()`; `ManagedDrainPolicy` was internal)*<br>`use apcore::lifecycle::{ReloadOptions, ReloadTimeoutPolicy};` *(via `Registry::reload` / `safe_unregister`; internal `DrainPlan` was crate-private)* | `from apcore_kit.runtime.reload import ManagedReloader`<br>`import { ManagedReloader } from "apcore-kit/runtime";`<br>`import type { ManagedDrainPolicy } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::reload::ManagedReloader;` | Refactored to take an injected candidate loader and call public Core slot-qualified generation/lease/conditional-replace APIs only |
| **System Modules, In-Memory `Toggle` & `UpdateConfigModule`** | Python<br>TypeScript<br>Rust | `from apcore.sys_modules.registration import register_sys_modules`<br>`from apcore.sys_modules.control import ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule`<br>`import { registerSysModules } from "apcore-js/sys-modules";`<br>`import { ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule } from "apcore-js/full";`<br>`use apcore::sys_modules::{ReloadModule, ToggleFeatureModule, ToggleState, UpdateConfigModule};` | `from apcore_kit.ops.sys_modules import register_sys_modules, ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule`<br>`import { registerSysModules, ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule } from "apcore-kit/ops";`<br>`use apcore_kit::ops::sys_modules::{ReloadModule, ToggleFeatureModule, ToggleState, UpdateConfigModule};` | In `0.34.1`, TS `ToggleState`/`ToggleFeatureModule`/`UpdateConfigModule`/`ReloadModule` live on `"apcore-js/full"`, while `registerSysModules` is also on `"apcore-js/sys-modules"`; disk `overrides` dropped |
| **Metrics, Prometheus Renderer, `ContextLogger`, `UsageExporter`** | Python<br>TypeScript<br>Rust | `from apcore.observability import MetricsCollector, MetricsMiddleware, render_prometheus_metrics, ContextLogger, ObsLoggingMiddleware, RedactionConfig, UsageExporter, NoopUsageExporter, PeriodicUsageExporter`<br>`import { MetricsCollector, MetricsMiddleware, ContextLogger, ObsLoggingMiddleware, RedactionConfig, renderPrometheusMetrics, NoopUsageExporter, PeriodicUsageExporter } from "apcore-js/observability";`<br>`import type { UsageExporter } from "apcore-js/observability";`<br>`use apcore::observability::{ContextLogger, MetricsCollector, MetricsMiddleware, NoopUsageExporter, PeriodicUsageExporter, render_prometheus_metrics, UsageExporter};` | `from apcore_kit.ops import MetricsCollector, MetricsObserver, render_prometheus_metrics, ContextLogger, LoggingObserver, RedactionConfig, UsageExporter, NoopUsageExporter, PeriodicUsageExporter`<br>`import { MetricsCollector, MetricsObserver, ContextLogger, LoggingObserver, RedactionConfig, renderPrometheusMetrics, NoopUsageExporter, PeriodicUsageExporter } from "apcore-kit/ops";`<br>`import type { UsageExporter } from "apcore-kit/ops";`<br>`use apcore_kit::ops::{ContextLogger, LoggingObserver, MetricsCollector, MetricsObserver, NoopUsageExporter, PeriodicUsageExporter, render_prometheus_metrics, UsageExporter};` | `MetricsMiddleware` and `ObsLoggingMiddleware` are retired; `MetricsObserver` and `LoggingObserver` implement Core's Step 11 `OutcomeObserver`. `UsageExporter` is a TypeScript `interface` (`import type`); reads Core's provisional `perception/UsageCollector`. |
| **Deduplicated `BindingLoader`** | Python<br>TypeScript<br>Rust | `from apcore.bindings import BindingLoader`<br>`import { BindingLoader } from "apcore-js/full";`<br>`use apcore::bindings::BindingLoader;` | `from apcore_kit.toolkit import BindingLoader`<br>`import { BindingLoader, BindingParser, parseBindingDocument } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::BindingLoader;` | In `0.34.1`, TS `BindingLoader` lives on `"apcore-js/full"` (not `"apcore-js/discovery"`); exposes metadata-only scan (`-> ScannedModule`) and trusted direct registration |
| **Shared `openai_strict` Validator** | Python<br>TypeScript<br>Rust | `from apcore.schema.openai_strict import detect_openai_strict_incompatibilities, assert_openai_strict_compatible`<br>`import { detectOpenAiStrictIncompatibilities, assertOpenAiStrictCompatible } from "apcore-js";`<br>`use apcore::schema::openai_strict::{detect_openai_strict_incompatibilities, assert_openai_strict_compatible};` | `from apcore_kit.toolkit import detect_openai_strict_incompatibilities, assert_openai_strict_compatible`<br>`import { detectOpenAiStrictIncompatibilities, assertOpenAiStrictCompatible } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::{detect_openai_strict_incompatibilities, assert_openai_strict_compatible};` | Shared lightweight zero-MCP-dep validator consumed by `toolkit/BindingLoader` (`BINDING_STRICT_SCHEMA_INCOMPATIBLE`) and gated `mcp/openai`; protocol-neutral `to_strict_schema` stays in Core |
| **File `SchemaLoader` & `FileRefResolver`** | Python<br>TypeScript<br>Rust | `from apcore.schema.loader import SchemaLoader`<br>`import { SchemaLoader } from "apcore-js/full";`<br>`use apcore::schema::loader::SchemaLoader;` | `from apcore_kit.toolkit import SchemaLoader, FileRefResolver`<br>`import { SchemaLoader, FileRefResolver } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::{FileRefResolver, SchemaLoader};` | In `0.34.1`, TS `SchemaLoader` lives on `"apcore-js/full"`; Core retains pure in-memory `$ref` cycle (`SCHEMA_CIRCULAR_REF`) and depth (`SCHEMA_MAX_DEPTH_EXCEEDED`) enforcement |
| **Minimal Directory Discovery** | Python<br>TypeScript<br>Rust | `from apcore.discovery import scan_extensions, scan_multi_root`<br>`import { createDiscoveryRegistry, createFilesystemDiscoveryPlugin } from "apcore-js/discovery";`<br>`use apcore::registry::DefaultDiscoverer;` | `from apcore_kit.toolkit.discovery import scan_extensions, scan_multi_root`<br>`import { createDiscoveryRegistry } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::discovery::DefaultDiscoverer;` | Await `createDiscoveryRegistry(roots, options)` and pass the populated registry to `createApp({ registry })` in TypeScript. Use explicit module exports and host-managed reloads. |
| **Compile-Time Schema Inference** | TypeScript | `import { inferModuleSchemas } from "apcore-js/compiler";` | `import { inferModuleSchemas } from "apcore-kit/toolkit";` | Install the optional `typescript` peer in the host build environment. |
| **Full-Stack Host Composition (`app`)** | Python<br>TypeScript<br>Rust | `from apcore.full import APCore`<br>`import { APCore } from "apcore-js/full";`<br>*(manual builder wiring in Rust `0.34.1`)* | `from apcore_kit.app import create_app`<br>`import { createApp } from "apcore-kit/app";`<br>`use apcore_kit::app::AppBuilder;` | New top-level host composition layer replacing `apcore.full` / `apcore-js/full` implicit assembly; explicitly composes opted-in `config`, `runtime`, `ops`, and `toolkit` layers (rejecting declared retired pipeline/middleware keys) and composes `ops` Prometheus renderer with `toolkit`'s HTTP listener |

Full-stack App assembly uses the governed executor in all three SDKs. Supply a Core `Authorizer` or a Kit ACL adapted through `ACLAuthorizer`, and a host `AuditSink` for fail-closed execution. App approval options now accept a `GovernedApprovalHandler` that verifies the final invocation snapshot and consumes its credential atomically.

In Python, use `attach_event_emitter(emitter, registry=registry, executor=executor)` from `apcore_kit.runtime` to subscribe to Core observations through the Kit emitter. Supply whichever Core components you want to observe. Call the returned function to detach the bridge.

In Rust, enable Kit's `runtime` feature and use `attach_registry_observer` or `attach_executor_observer` with a Kit `EventEmitter`. Detach with the corresponding Core component's `remove_observer(handle)`. Call `shutdown()` to stop admission and await `flush(timeout_ms)` to drain accepted events.

In Python, import metrics and usage exporters from `apcore_kit.ops`. To count registry callback failures, use `MetricsCollector.attach_registry(registry)` and call the returned function when the host shuts down. Kit app assembly manages this attachment when metrics are enabled. Use `apcore.TraceContext` for W3C headers and let the host's tracer own spans and export.

In Rust, use `TraceContext::inbound_parent_id(&context)` to read the incoming span ID when creating a host-owned span. Supply that host span's ID to `TraceContext::inject_checked` for outbound propagation. Import `ErrorHistory` and `ErrorHistoryObserver` from `apcore::perception` and register the observer as a Step 11 `OutcomeObserver`; the error-history snapshot shapes remain provisional until Core Gate C-5.

In TypeScript, connect the Kit emitter with `attachEventEmitter(emitter, { registry, executor })` from `apcore-kit/runtime`. Call the returned function to detach. Import the pure-memory observers `ErrorHistoryObserver` and `ThresholdAlertObserver` from `apcore-js/perception` and register them as Step 11 `OutcomeObserver`s on the governed executor.

The governed executor has no editable middleware chain. Register resilience as typed extensions instead: a `CircuitBreakerGuard` in `admission_guards` refuses dispatch before Step 9, and Step 11 `OutcomeObserver`s receive only the settled, redacted outcome. In TypeScript, a host can also apply circuit admission from a `CallbackAuthorizer` during post-validation authorization, using the invocation's `Context`. For retries, wait for the settled outcome and submit a new executor call only for a retryable failure with `execution_state: "not_executed"`; `OuterRetryDriver` encodes this rule.

For TypeScript background tasks, pass `{ context, retry: new TaskRetryConfig(options) }` to `AsyncTaskManager.submit` to opt into redispatch under the same settled-outcome rule. Start periodic retention cleanup with `await manager.startReaper({ ttlSeconds, sweepIntervalMs })` or run one sweep with `await manager.cleanup(ttlSeconds)`.

For Rust, construct `AsyncTaskManager::new(executor, max_concurrent, max_tasks)` from `apcore_kit::runtime` and await submission and cancellation. Use `with_store` and the fallible async `TaskStore` methods for a persistent backend. Store implementations can return a structured error with `apcore_kit::runtime::task_store_unavailable`. Task records serialize timestamps as epoch seconds and accept the earlier Kit format with `created_at` and RFC 3339 timestamps when deserializing. Enable the `runtime` feature for direct use of the task manager, or the `mcp` feature for the in-memory MCP bridge.

Import `TaskStoreError` from `apcore-kit/runtime`. Await task reads and cancellation, and implement the asynchronous `TaskStore` methods `save`, `get`, `list`, `delete`, and `listExpired`. The TypeScript store uses epoch seconds for its timestamps. When migrating a store from the earlier Kit API, convert ISO timestamps to epoch seconds and populate `submittedAt` from `createdAt`. Set `maxConcurrent` to limit running attempts and `maxTasks` to cap admitted pending and running tasks.

In TypeScript modules that used `context.logger`, use the application logger or create a correlated logger with `ContextLogger.fromContext(context, name, { sink })` from `apcore-kit/ops`. Supply a `sink` for structured `info`, `warn`, and `error` records or an `output` writer for JSON or text at any level. Kit's `LoggingObserver` consumes Core's captured redacted payloads, including the governed executor's settled outcome; it never carries raw arguments.

In Python, import `ContextLogger`, `LoggingObserver`, and `RedactionConfig` from `apcore_kit.ops`. `ContextLogger` uses the host's standard logging configuration unless you supply an explicit JSON or text output writer. Add `LoggingObserver` to `outcome_observers` explicitly to emit invocation records. Log redaction replaces containers beyond its depth limit and represents circular references with a marker.

In Rust, enable Kit's `ops` feature for `apcore_kit::ops::{ContextLogger, LogFormat, LoggingObserver}`. Use `ContextLogger::named("app")` to replace the former Core constructor that took a name, and call `set_writer` for explicit JSON or text output. Logger rules accept Core's compiled redaction policy through `set_redaction_config`. `LoggingObserver` is an `OutcomeObserver`; register it in governed assembly rather than installing a logging middleware.

Rust hosts register `NamespaceRegistration` and bare variable mappings on a Kit `Config` instance before loading it. Use `config.load(path, env)` for an explicit document and environment map or `config.discover_registered()` to discover the document and read the process environment. Namespace registrations are scoped to that instance. An `apcore:` document applies registered namespace defaults and dispatches each prefixed variable to its longest matching namespace.

Rust Core applies its default sensitive-key policy to governed audit records. Kit's Rust App compiles `obs.redaction.*` from the supplied configuration before creating the executor. A supplied `sensitive_keys` list replaces the defaults, including when the list is empty. Invalid regex patterns reject App startup. The older `observability.redaction.*` keys remain available during the RC bridge and emit a warning when used.

App startup rejects declarative edits to the fixed governed layout. A declared `mcp.pipeline`, `pipeline`, `middleware`, or `mcp.middleware` key, including an empty array or `null`, fails startup with `CONFIG_INVALID`. Move custom access decisions to an `Authorizer` and install telemetry through `OutcomeObserver`s. Rust MCP applies the same check before completing startup, including when an injected Executor takes precedence. There is no configurable step factory: `register_step_type` and the compatibility step compiler are retired.

Python hosts can use `create_discovery_registry(roots)` for a new registry or `DefaultDiscoverer(roots).register_into(registry)` for an existing one. Use `register_into_async(registry)` when modules define async lifecycle hooks. Kit loads candidate files and companion metadata, then registers each module through Core's public API. Discovery logs unreadable metadata or failed registration for the affected file and continues with the other candidates. Replace `Registry(extensions_dir=...)`, `Registry.discover()`, `Registry.discover_async()`, and `Registry.set_discoverer()` with these Kit entry points. Register multi-class modules individually or declare explicit bindings in Kit.

Python `APCore()` now uses governed execution. Supply `APCoreOptions` for in-memory governance and `ExecutorSettings` for execution budgets. Use Kit `create_app` for file configuration, discovery and host resources. For managed shutdown, `await app.shutdown()` drains registered modules and reports whether the terminal host event was delivered. `app.start_shutdown()` exposes the same operation for progress polling.

Python A2A `serve` and `async_serve` create a governed executor when passed a registry or an extensions path. Use `authorizer` and `audit_sink` to configure admission and audit, and supply a `GovernedApprovalHandler` when a skill requires approval. A server without an Authorizer advertises no callable skills. With a supplied executor, configure these providers on that executor.

Rust A2A can assemble a governed executor for a registry, extensions directory, or OpenAPI document. Set `APCoreA2AConfig::governance` with the host's `Authorizer` and `AuditSink`, and supply a `GovernedApprovalHandler` for skills that require approval. For an extensions directory, use `APCoreA2ABuilder::extension_discoverer` with a Toolkit `DefaultDiscoverer` configured with a module factory. `serve`, `async_serve`, and `async_serve_with_auth` validate governance and authentication before opening a listener. Configure authentication with `APCoreA2ABuilder::authenticator` or pass it explicitly to `async_serve_with_auth`. When passing `BackendSource::Executor`, configure governance directly on that executor. Use `build_app` for in-process router assembly, and supply governance and authentication explicitly when mounting the router on a network server.

A governed Rust A2A task awaiting approval reports `TASK_STATE_INPUT_REQUIRED`. When the host delivers the private credential through its authenticated review channel, send a new `SendMessage` request for the same skill and original arguments. Put `_approval_token` in the data part alongside those arguments. Core removes it before validation, verifies the bound invocation, and consumes the credential at dispatch.

Use the Rust `a2a` feature for in-memory registry or executor backends. Enable `a2a-host` for Toolkit extension discovery and to install `apcore-a2a`, `ops` for the optional system modules, or `openapi` for the optional proxy backend. The standalone command uses `a2a-host,openapi` to serve OpenAPI directly.

The standalone Rust `apcore-a2a` command requires `APCORE_JWT_SECRET` (an HS256 secret of at least 32 bytes), `APCORE_A2A_ACL_FILE` (a Kit ACL YAML file), and `APCORE_A2A_AUDIT_FILE` (a dedicated JSONL file for each process). Set `APCORE_A2A_JWT_ISSUER` and `APCORE_A2A_JWT_AUDIENCE` to validate those claims. Tokens must include `sub` and `exp`. Use `--host` or `APCORE_A2A_HOST` to select the bind address. The audit sink syncs records before acknowledging them. Use the embedded Rust API with a `GovernedApprovalHandler` for approval-required calls, and supply a module factory there to serve native Rust extensions.

Rust A2A emits `a2a.invoke` tracing spans for unary, artifact, and streaming calls. The spans carry the module ID, trace ID, operation and elapsed timing. The standalone command emits span closure to stderr and supports `RUST_LOG`. Use the governed audit sink for redacted invocation payloads. Building an A2A router leaves the executor's configured typed extensions intact.

In Rust, use `mcp` for in-memory registry and executor backends. Add `mcp-host` for Config Bus discovery, configured observability, OpenAPI backends, or the `apcore-mcp` binary. Add `mcp-openai` for `OpenAIConverter` or `to_openai_tools`. Rich Markdown tool descriptions also use the optional `toolkit` feature.

Rust MCP Streamable HTTP, SSE, and `APCoreMCP::async_serve` require an authenticated caller and a governed executor with an `Authorizer` and a fail-closed `AuditSink`. Supply these when creating an executor or pass `GovernedConfig` through `.governance(...)` for a registry backend. Configure approval on the governed executor with a `GovernedApprovalHandler`. After the host delivers the resume credential, retry the foreground tool call with the original arguments and `params._meta.approvalId`. `/health` and `/metrics` can be exempted from authentication. The explorer and MCP protocol endpoints require authenticated requests.

With `mcp-host` and a registry backend, either set `GovernedConfig.authorizer` or let the builder create it from a Kit ACL passed to `.acl(...)` or declared under `mcp.acl`. The explicit Kit ACL takes precedence over YAML. A prebuilt governed executor supplies its own authorizer.

Python and TypeScript MCP use the authorizer already configured on a supplied governed executor or APCore client. For a registry backend, the MCP `acl` option and Config Bus `mcp.acl` are wrapped in the official `ACLAuthorizer` and executed through Governed Assembly Mode; they are no longer attached with `set_acl`/`setAcl`. A prebuilt executor must already carry its authorizer, and supplying `acl` alongside it is rejected.

### Final governance cutover

The stable pair (`apcore 0.35.0`, `apcore-kit 0.3.0`) removes the legacy executor and its combined approval bridge. Configure the authorizer and audit sink at assembly time. For explicit local single-principal use, select `AllowAllAuthorizer` and `NoopAuditSink`. For remote use, supply a default-deny authorizer and connect the transport's verified identity to Core. An executor with no configured authorizer denies calls.

Move inline approvals to a `GovernedApprovalHandler` before upgrading. For pending approvals, store the final invocation binding and implement read-only `verify_approval` and atomic `consume_approval`. Run the host cutover checks against the governed executor before updating production lockfiles. Consumers who need the old execution contract can retain the `0.34.1` / `0.2.x` pair.

Rust MCP tool errors carry structured audit recovery under `result._meta.apcore.recovery`. Successful local `fail_open` calls retain their output and carry the diagnostic under `result._meta.apcore.audit_diagnostic`. A caller may supply `params._meta.apcore.idempotency_key` as an opaque audit correlation key. Replay and deduplication remain application responsibilities.

TypeScript A2A attaches audit recovery to JSON-RPC `error.data` and persists it under `metadata.apcore.recovery` on failed and canceled tasks. A successful `fail_open` task retains its artifacts and carries `metadata.apcore.audit_diagnostic`. A message may supply `metadata.idempotency_key` for audit correlation.

TypeScript MCP ordinary calls, streaming calls, and `__apcore_task_status` report audit recovery in `result._meta.apcore.recovery`. Successful local `fail_open` results retain their output and add `result._meta.apcore.audit_diagnostic`. The `params._meta.apcore.idempotency_key` field also carries through background submissions.

For standalone Rust `apcore-mcp` HTTP deployments, configure JWT verification, `--acl-file` (`APCORE_MCP_ACL_FILE`), and `--audit-file` (`APCORE_MCP_AUDIT_FILE`). Use a dedicated audit file for each process. The current stdio transport supports local single-principal callers. A deployment started with `--remote-gateway` (`APCORE_MCP_REMOTE_GATEWAY=true`) rejects stdio because the transport has no verified caller identity channel. Expose authenticated HTTP when a gateway needs to forward individual caller identities.

The Python `apcore-a2a serve` command loads its authorization policy from the Kit `acl.root` configuration. Use the Python API with an explicit `AuditSink` when dispatch must require an acknowledged audit record. Where audit delivery is optional, the CLI supports `--audit-fail-open`. The configured authorization policy and approval requirements still apply.

Python CLI commands with a CLI-owned executor use governed approval for both module annotations and configured ACL rules. Interactive prompts, `--yes`, and `--approval-timeout` apply to the command invocation. Governed intent and outcome records are written to `~/.apcore-cli/audit.governed.jsonl`. An unavailable audit file prevents dispatch. The CLI continues to gate sandbox execution separately before spawning its worker. For an injected governed executor, configure the Authorizer, AuditSink, and approval handler where the executor is created.

The standalone TypeScript `apcore-cli` discovers extensions through Kit Toolkit before running built-in and generated module commands. It resolves the extensions root from `--extensions-dir`, `APCORE_EXTENSIONS_ROOT`, the project configuration, or `./extensions`. Embedded `createCli({ registry })` stays synchronous and builds a governed executor for the supplied Core Registry. Both assembly paths apply the configured ACL and command-scoped approval options, and require acknowledgement from `~/.apcore-cli/audit.governed.jsonl` before dispatch. Configure the Authorizer, AuditSink, and approval handler when supplying your own governed executor. The governed CLI currently rejects `--sandbox` before dispatch. The compatibility worker re-discovers extensions in a fresh process and does not receive the governed invocation. A governed subprocess host must preserve authorization, single-use approval binding, and audit acknowledgement across the dispatch boundary.

#### Migrating the ACL rule engine {#migrating-the-acl-rule-engine}

Load ACL rules with Kit's `ACL` and pass an `ACLAuthorizer` to the governed Core executor. Python and TypeScript expose both through Kit `config`. In Rust, use `apcore_kit::config::acl::{ACL, ACLAuthorizer}`. The host must still supply an `AuditSink` and, when calls can require approval, a governed approval handler. Use the executor's caller-aware discovery APIs for capability visibility.

Import `ACLRuleError` from `apcore_kit.config` in Python and `apcore-kit/config` in TypeScript. In Rust, read `ModuleError::wire_code()` to match `ACL_RULE_ERROR`. Core still emits `ACL_DENIED` when its executor rejects a call.

Under Governed Assembly, A2A Agent Cards derive skill visibility from the executor's caller-aware capability summaries. The public card advertises skills whose access hint is `allowed`. The authenticated extended card can also show visible skills that require approval or depend on invocation arguments.

#### Replacing Core facade operations for system modules {#replacing-core-system-module-facade}

Core `APCore` no longer owns registration, startup error reporting, or event delivery for `system.*` modules. Use Kit's host assembly or register the modules explicitly through the `ops` entry point.

Import `SysModuleRegistrationError` and `SysModulesDisabledError` from `apcore_kit.ops` in Python and `apcore-kit/ops` in TypeScript. Their wire codes remain `SYS_MODULE_REGISTRATION_FAILED` and `SYS_MODULES_DISABLED`. In Rust, inspect `ModuleError::wire_code()` when matching an `ops` error across the bridge and slim releases.

| Former facade operation | Replacement |
| --- | --- |
| `APCore.enable` / `disable` | Call `registry.enable` / `disable` on the Core registry. Python and TypeScript accept a version slot argument and return a `GenerationHandle`. Rust also provides `enable_slot` / `disable_slot` for an explicit slot. To expose a governed operational command, register Kit's `system.control.toggle_feature` and authorize the call through the host executor. |
| `APCore.events()` | Use the Kit App's `event_emitter` in Python or `eventEmitter` in TypeScript when events are enabled. Hosts that assemble their own runtime can own an `EventEmitter` from Kit `runtime` and connect it to Core observers. Rust hosts can use `apcore_kit::runtime::events::EventEmitter`. |
| `APCore.sys_modules_errors` and equivalent facade accessors | Use the result of explicit Kit system-module registration and handle startup failures at composition time. With `fail_on_error` in Python or Rust, or `failOnError` in TypeScript, the first registration failure is raised or returned as an error. Otherwise registration continues and returns the IDs that succeeded. |
| Construction-time registration of `system.*` | Assemble a Kit App or call `register_sys_modules` in Python or Rust, or `registerSysModules` in TypeScript, against the same registry your executor uses. The App exposes successful registrations as `sys_module_ids` in Python, `sysModules` in TypeScript, and `sys_modules` in Rust. |

### 2.2 Subsystems Staying in Core `0.35` & Disposition of Portable TS Core Subpaths

| Subsystem / Old Subpath | Language | Shipped Old Import (`0.34.1` / `0.2.1`) | Target New Import (`0.35.0` / `0.3.0`) | Disposition & Notes |
| --- | --- | --- | --- | --- |
| **`ErrorHistory` & `ErrorHistoryObserver`** | Python<br>TypeScript<br>Rust | `from apcore.observability import ErrorHistory`<br>`from apcore.middleware import ErrorHistoryMiddleware`<br>`import { ErrorHistory } from "apcore-js/full";`<br>`import { ErrorHistoryMiddleware } from "apcore-js";`<br>`use apcore::observability::{ErrorHistory, ErrorHistoryMiddleware};` | `from apcore.perception import ErrorHistory, ErrorHistoryObserver`<br>`import { ErrorHistory, ErrorHistoryObserver } from "apcore-js/perception";`<br>`use apcore::perception::{ErrorHistory, ErrorHistoryObserver};` | **Stays in Core** (pure in-memory, zero `StorageBackend`); the `*Middleware` adapter is retired and replaced by the Step 11 `ErrorHistoryObserver`; snapshot shapes provisional until Gate `C-5` |
| **`UsageCollector` & `UsageObserver`** | Python<br>TypeScript<br>Rust | `from apcore.observability import UsageCollector, UsageMiddleware`<br>`import { UsageCollector, UsageMiddleware, bucketKey } from "apcore-kit/core/observability";`<br>`use apcore::observability::usage::{UsageCollector, UsageMiddleware};` | `from apcore.perception import UsageCollector, UsageObserver`<br>`import { UsageCollector, UsageObserver } from "apcore-js/perception";`<br>`use apcore::perception::{UsageCollector, UsageObserver};` | **Stays in Core** (pure in-memory, zero `StorageBackend` / `UsageExporter`); the middleware adapter is retired; `UsageExporter` moves to `apcore-kit/ops` |
| **`ThresholdAlertObserver`** *(formerly `ThresholdAlertMiddleware` / `PlatformNotifyMiddleware`)* | Python<br>TypeScript<br>Rust | `from apcore.middleware import PlatformNotifyMiddleware`<br>`import { PlatformNotifyMiddleware } from "apcore-kit/core";`<br>`use apcore::middleware::PlatformNotifyMiddleware;` | `from apcore.perception import ThresholdAlertObserver`<br>`import { ThresholdAlertObserver } from "apcore-js/perception";`<br>`use apcore::perception::ThresholdAlertObserver;` | **Stays in Core**; uses `UsageCollector` + `on_alert` callback (zero `MetricsCollector` / `EventEmitter`) |
| **Portable `./core/context-keys`** | TypeScript | `import { REDACTED_OUTPUT } from "apcore-kit/core/context-keys";` | **Unchanged:** `"apcore-kit/core/context-keys"` (mirrors `"apcore-js/context-keys"`) | Remains portable (Browser / Edge / Deno / Node) for Core keys (`REDACTED_OUTPUT`, etc.) |
| **Retired `RETRY_COUNT_BASE` Context Key** | TypeScript | `import { RETRY_COUNT_BASE } from "apcore-kit/core/context-keys";` | **Removed** (no replacement) | Removed alongside `LOGGING_START`, `METRICS_STARTS`, `TRACING_SAMPLED`, and `TRACING_SPANS`. `RetryMiddleware`, which consumed it, is retired; use `OuterRetryDriver`, which owns its attempt bookkeeping. |
| **Retired `./core/observability` (Remaining Symbols)** | TypeScript | `TracingMiddleware`, `BatchSpanProcessor`, `SimpleSpanProcessor`, `StdoutExporter`, `InMemoryExporter`, `OTLPExporter`, `createSpan`, `InMemoryObservabilityStore`, `InMemoryStorageBackend` | **Removed** (no Core or Kit replacement) | Replace with standard OpenTelemetry SDK and host storage sinks; `MetricsCollector`, `MetricsObserver`, `ContextLogger`, `LoggingObserver`, `RedactionConfig`, `DEFAULT_REDACTION_FIELD_PATTERNS`, `renderPrometheusMetrics`, `NoopUsageExporter`, `PeriodicUsageExporter`, `type UsageExporter` move to `apcore-kit/ops` |

### 2.3 Extras, Cargo Features, and TypeScript Option B Install Migration

| Language | Retired in `0.3.0` | New Native `0.3.0` Selection |
| --- | --- | --- |
| **Python** (`pyproject.toml`) | `core-config`, `core-discovery`, `core-events`, `core-observability`, `core-full`; base `PyYAML`; forced `apcore[config,discovery]` on `mcp`/`a2a`/`cli` | Base = `apcore` only; extras: `[config]`, `[runtime]`, `[ops]`, `[toolkit]`, `[openapi]`, `[http-proxy]`, `[auth]`, `[json-schema]`, `[packs]` (`cryptography` + `httpx`), `[app]`, `[mcp]`, `[a2a]`, `[cli]` (in-memory dispatch without `config`/`toolkit`; file discovery opts into `[config,toolkit]`), `[all]` |
| **Rust** (`Cargo.toml`) | `core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-observability`, `core-sys-modules`, `core-full`, `notify-types = "=2.1.0"`, unconditional direct `serde_yaml_ng`/`syn`/`ureq`/`walkdir` | `default = []` (`apcore` only); features: `core-macros`, `config`, `runtime`, `ops`, `toolkit`, `http-proxy`, `openapi`, `device-auth`, `prometheus-server`, `app` (includes `prometheus-server`), `mcp` (transport-only), `mcp-host`, `mcp-openai`, `a2a` (transport-only), `cli` (in-memory command projection and dispatch), `cli-host` (standalone binary, YAML defaults, filesystem discovery, OpenAPI, and device login), `all` (shipped Rust features; `packs` deferred to Phase 3 per `docs/packs/srs.md`) |

Rust embedders can retain `cli` for command projection and dispatch against a supplied executor. Enable `cli-host` to install `apcore-cli` or use the YAML configuration, filesystem discovery, and other standalone helpers. The embedded dispatcher accepts explicit CLI flags and leaves standalone input limits and approval defaults to the process entry point.

Rust callers that work directly with Kit ACL rules use `apcore_kit::config::acl::{AccessDecision, GovernanceProjection, JsonType}`. These types belong to the Kit rule engine. A governed Core executor receives the authorization decision through Kit's `ACLAuthorizer`.

Python callers running an ACL check with simulated arguments can use `apcore_kit.config.GovernanceProjection.of(arguments)` and pass it as `projection=` to `ACL.check_access`. The projection contains argument names and types and excludes the approval resume credential.

| **TypeScript** (`package.json` — **Locked Option B**) | Node-only `./core/{full,config,discovery,sys-modules,events,compiler}` & legacy `./core/observability`; hard base `dependencies` on MCP/A2A/Express/Commander/YAML/`uuid`/`@sinclair/typebox` | Single package `apcore-kit` with required `peerDependencies: { "apcore-js": ... }` (plus runtime single-copy `Symbol.for` guard) and optional `peerDependencies` (replacing `uuid` with `node:crypto` `randomUUID` and replacing or peer-gating `@sinclair/typebox`, never relying on hoisting). Install `apcore-js` + `apcore-kit` plus only the peers your subpaths use (e.g., `js-yaml` for `./config` or YAML `./toolkit`; `@modelcontextprotocol/sdk`, `@modelcontextprotocol/node`, `@modelcontextprotocol/server`, `express`, `ajv`, `jsonwebtoken`, `mcp-embedded-ui` for `./mcp`; `@a2a-js/sdk`, `express`, `jsonwebtoken` for `./a2a`; `commander`, `ajv`, `string-width`, `wrap-ansi` for `./cli`). Preserves all non-retired Kit subpaths (including `"node"`-only `./packs` and gated `./mcp/openai`) and all 3 `bin` commands with deterministic missing-peer diagnostics. |

---

## 3. Deprecation Window, Compatibility, and Rollback Guarantees

1. **`apcore-js/core` Compatibility Alias**: `apcore-js` keeps its lightweight `apcore-js/core` export alias through the announced `0.35.x` deprecation window.
2. **Core Re-Export Identity Guarantee**: `apcore_kit.core`, `apcore-kit/core`, and `apcore_kit::core` re-export the exact same runtime objects and types as `apcore` / `apcore-js` (`is` / `===` / Rust type equality), enforced in TypeScript via required `peerDependencies` for `apcore-js` + runtime single-copy guard.
3. **Mandatory Remote Governance**. Network, multi-tenant, and gateway-exposed hosts must verify caller identity and run the governed pipeline with a default-deny authorizer. Reject a supplied executor whose governed posture cannot be verified. Reject a declared `mcp.pipeline`, `pipeline`, `middleware`, or `mcp.middleware` key at startup with `CONFIG_INVALID`; there is no configurable pipeline. A prebuilt executor owns its configuration, and a registry backend uses the fixed governed pipeline. A local single-principal host can explicitly supply `AllowAllAuthorizer` on the same pipeline.
4. **Lockfile Rollback Guarantee**: Validation hosts MUST verify clean rollback to `0.34.x` / `0.2.x` lockfiles (`uv.lock`, `pnpm-lock.yaml`, `Cargo.lock`) before Phase 3 removes any outgoing code from Core.
5. **Retired Subsystems (No Kit Replacement)**:
   - Self-rolled OTLP/Tracing SDK and `StorageBackend` -> standard OpenTelemetry SDKs + host storage via Core `AuditSink` / `OutcomeObserver`.
   - OS file-watch auto-reload (`watchdog`, `fs.watch`, `notify`) -> explicit tested reload via `apcore-kit/runtime`'s `ManagedReloader`.
   - Disk-writing `sys_modules/overrides` (`OverridesStore` / `overrides_path`) -> pure in-memory `Toggle` and `UpdateConfigModule` in `apcore-kit/ops`.
   - Configured event subscribers and their factories -> app-owned in-memory `EventEmitter` subscriptions. In Python, call `app.event_emitter.subscribe(subscriber)` and set the subscriber's `event_pattern` to select event types. Use `CircuitBreakerGuard` for execution-level circuit breaking.

For Python hosts using `extensions.root` or `extensions.roots`, load the Kit config, pass it to the Toolkit discoverer, and inject the populated registry into the app.

```python
from apcore_kit.app import create_app
from apcore_kit.config import Config
from apcore_kit.toolkit import create_discovery_registry

config = Config.load("apcore.yaml")
registry = create_discovery_registry(config=config)
app = create_app(config=config, registry=registry)
```

---

## 4. P0 Governance, Approval, and Audit Behavioral Checklist

Verify every item below before declaring an application migration complete:

- [ ] **Two-Phase `Authorizer` & Caller-Exposure Remote Governance**: Wire `apcore-kit/config`'s `ACL` (or a custom `Authorizer`) so Phase 1 rejects unauthorized callers before schema validation diagnostics, approval prompts, or preview outputs are disclosed, while permitting guarded validation for argument-scoped rules. Confirm every remote, network, multi-tenant, or gateway-exposed surface rejects an injected prebuilt `Executor` whose fail-closed governed posture and verified host identity cannot be established.
- [ ] **Complete 9-Field Single-Use Approval Binding, `ExecutionPolicy` Merge & Step 8 Atomic Lease**: Strip approval credentials in Step 1; enforce expiry and atomic single-use consumption at Step 8 (separating read-only Step 7 verification from Step 8 admission commit); apply all three merged approval sources (live-module OR registry-descriptor `requires_approval`/`destructive`, PLUS `ExecutionPolicy`, PLUS `Authorizer`); bind all 9 fields (`registry_namespace`, `resolved_module_id`, `module_version`, `version_slot`, `registration_generation`, `caller_id`, `identity_projection`, `canonical_args_digest`, `digest_encoding_version`); acquire execution leases strictly in Step 8 (never across `APPROVAL_PENDING` or Step 2/3); and restrict Step 5-only mutation re-entry strictly to argument-only changes where every admission field remains identical (forcing full Step 2/3 re-entry otherwise).
- [ ] **Unified Structured Audit Recovery Across All Terminal Boundaries**: Confirm `AUDIT_RESERVATION_FAILED` (`execution_state: "not_executed"`, `executed: false`) aborts before side effects; confirm post-dispatch audit failures surface Core's exact fields (`audit_id`, `attempt_id`, `trace_id`, `idempotency_key`, `execution_state`, `executed` [`true`/`false`/`null`], `audit_status`, `module_outcome` [`ok`/`error`/`cancelled`/`unknown`], `module_error_code`, effective `retryable: false`) across MCP errors, A2A JSON-RPC `error.data` (`errors.ts`) + failed/cancelled task `metadata` (`executor.ts`), and CLI JSON/stderr; confirm successful `fail_open` invocations preserve their normal result with out-of-band diagnostics; confirm `OuterRetryDriver` waits for Step 11 settlement and never redispatches `executed` or `unknown` attempts; and confirm redeemable credentials never appear in audit or diagnostic payloads.
- [ ] **Partition-scoped approval revocation**. Store the current epoch with approval authority state, compare it in read-only verification and in the same atomic operation as consumption, and reject legacy bindings without the structured scope. Test revocation after verification, preservation of another partition and new approval after rebinding the affected partition to the current epoch. The Kit MCP in-memory store can drive local checks. Hosts using a durable store need shared persistent epochs and atomic compare-and-consume across replicas.
- [ ] **Required audit for pending approval**. The Kit MCP in-memory store implements attempt-bound audit gating for local use and testing. Configure a durable audit-gated store and coordinator in hosts that persist asynchronous approvals. Test that verification and consumption both reject grants before confirmation and that missing or failed confirmation produces `AUDIT_PRE_DISPATCH_FAILED` without publishing the pending ID.
- [ ] **Transport-Only / In-Memory Surface Assembly**: Where an application constructs its `Registry` in code, confirm `mcp`, `a2a`, and `cli` in-memory entry points start without installing `config`, filesystem discovery, or `ops`, and confirm `mcp/openai` stays independently gated from transport-only `mcp`.

---

## 5. Validation Host Archetype Checklists

`apcore 1.0.0` freezes only after paired `0.35.x` / `0.3.x` candidates pass real-world verification across four distinct host archetypes (covering Rust, Python, TypeScript CLI/MCP, and TypeScript HTTP-framework integration):

### Archetype 1 (Rust) — Subprocess & CLI Governance Host

*Profile:* Multi-entry Rust host projecting the same capability set across native subprocess execution, command shims, direct module calls, MCP, and A2A, where OS process isolation (subprocess sandbox plan) belongs to the host and approval audit hooks observe policy and approval steps.

- [ ] Replace `core-config` feature with native `config` and `runtime` features (`default = []`); migrate `Config` and `ACL` to `apcore_kit::config`, `CircuitBreakerGuard` and `OuterRetryDriver` to `apcore_kit::runtime`, and `LoggingObserver` to `apcore_kit::ops`.
- [ ] Verify legacy approval-audit hooks against the new merged two-phase authorization + single-use approval gate without losing audit correlation or leaking credentials.
- [ ] Verify identical admission, approval, and audit governance for the same capability across native `exec`, shim, direct module call, MCP, and A2A.
- [ ] Verify `preflight` never dispatches side effects, child-call scope/delegation enforcement holds, and host-owned subprocess sandbox failure paths propagate cleanly.

### Archetype 2 (Python) — Multi-Surface Workflow & Task Orchestrator Host

*Profile:* Python host exposing task capabilities across REST, MCP, A2A, and CLI through a shared `Registry` and `Executor`, with domain-owned task ownership checks and transactional submission receipts.

- [ ] Migrate host imports (`Config`, `ACL`, `AsyncTaskManager`, resilience extensions, `ops`) from `apcore` to `apcore-kit` extras (`[config]`, `[runtime]`, `[ops]`, `[mcp]`, `[a2a]`, `[cli]`) and verify base-only / minimal-extra isolation.
- [ ] Verify identical visibility, approval, and execution outcomes for the same principal and arguments across REST, MCP, A2A, and CLI; reconcile REST descriptor catalog visibility with actual execution permissions.
- [ ] Verify approval pause/resume, concurrent resume producing at most one dispatch, concurrent resubmission with the same `idempotency_key` yielding one receipt, and same-key different-arguments conflict rejection.
- [ ] Verify streaming output redaction, error redaction, cancellation propagation, and domain task-ownership enforcement.
- [ ] **Boundary audit assertion:** Inject post-dispatch audit sink failure (`fail_closed` and `fail_open`) at the **actual REST and task wrapper boundary** for both confirmed completion (`execution_state: "executed"`, `executed: true`) and ambiguous completion (`execution_state: "unknown"`, `executed: null`), asserting that `execution_state`, `executed`, `retryable: false`, `audit_id`, `attempt_id`, `trace_id`, `idempotency_key`, and `module_outcome` survive intact and never trigger duplicate dispatch.

### Archetype 3 (TypeScript) — CLI + MCP Application Host (Legacy Split-Package Migration)

*Profile:* TypeScript application migrating from legacy split packages to `apcore-js` + `apcore-kit` (Option B), driving both a structured CLI (with custom aliases, validation, JSON output, and exit codes) and an MCP server over file-backed state and external publishing actions.

- [ ] Migrate dependencies from legacy split packages to **`apcore-js`** + **`apcore-kit`** (plus required Option B optional peers), verifying exact `apcore-js` object identity (`===`) across direct and `apcore-kit/core` imports.
- [ ] Preserve existing CLI command names, aliases, `--help` text, `--format json` shapes, exit codes, and the MCP tool manifest on a read-only baseline capability.
- [ ] Run simulated publishing tests confirming CLI `--dry-run` performs zero external delivery and duplicate submission preserves idempotency boundaries.
- [ ] **Boundary audit assertion:** Inject pre-dispatch reservation failure (`execution_state: "not_executed"`, `executed: false`) and post-dispatch audit failure across separate confirmed (`execution_state: "executed"`, `executed: true`) and ambiguous (`execution_state: "unknown"`, `executed: null`) cases at the **actual CLI and publishing wrapper boundary**, confirming non-retryable exit/error semantics so unknown external publish outcomes never silently retry.

### Archetype 4 (TypeScript Web Framework) — HTTP-Framework Web Host (Diagnostics & File-Based Approval)

*Profile:* TypeScript web application mounting HTTP routes and MCP endpoints through an edge/web HTTP framework adapter, combining read-only diagnostic capabilities with file-based approval rules and an idempotent domain evidence store.

- [ ] **Prerequisite:** Publish a compatible **TypeScript HTTP-framework adapter prerelease candidate** targeting `apcore-js 0.35.0-rc.*` + `apcore-kit 0.3.0-rc.*` **before** cutting over the host, while keeping the currently supported adapter release maintained until cutover verification completes.
- [ ] Migrate read-only diagnostic capabilities and file-based approval capabilities in sequence; verify verified host request identity propagation, HTTP route mounting, file-based approval matching, and fail-closed remote governance (including when passing a prebuilt `Executor`).
- [ ] Verify idempotent domain evidence writes remain decoupled from Core and tolerate retry suppression on post-dispatch audit failure.
- [ ] Add CLI projection only where an explicit operator workflow requires it.

---

## 6. Disposition of Framework Integration Adapters

External framework adapter packages currently depending on legacy surface packages follow three lifecycle tiers balancing active host dependencies, cross-language reference value, and maintenance scope (without assuming zero external adoption):

| Adapter Category | Language | Value to Standard / Ecosystem | 0.3 Disposition & Migration Notes |
| --- | --- | --- | --- |
| **Edge / Web HTTP Router Adapter** | TypeScript | Adapts HTTP request identity, route registration, and MCP mounting for web hosts | **Publish compatible prerelease candidate BEFORE Archetype 4 cutover** and maintain the current supported release through cutover verification. Document the boundary between demo identity mapping and verified host identity injection. |
| **ASGI Web Framework Adapter** | Python | Native ASGI route scanning and request-context integration | **Keep as minimal Python framework reference.** Verify `toolkit` scanner and `core` / `config` integration on `0.35` / `0.3`. |
| **Async HTTP Framework Adapter** | Rust | Injects HTTP request extensions into Core `Context` / `Identity` | **Keep as minimal Rust framework reference.** Verify `apcore_kit::core` identity wiring on `0.35` / `0.3`. |
| **WSGI Web Framework Adapters** | Python | App lifecycle extensions, binding registration, and REST/API schema extraction scanners | **Transition to reference maintenance.** Verify existing config, identity source, binding, and scanning migration notes before freezing. |
| **DI Enterprise Web Framework Adapter** | TypeScript | Decorator-based capability discovery and dependency-injection integration | **Transition to reference maintenance** (absent an active blocker). Preserve DI and trusted identity-source documentation. |
| **Agent Framework Toolset Adapter** | Python | Validates code-direct toolset invocation projecting agent run-context identity through `Executor` | **Transition package to reference maintenance** while retaining a minimal integration test proving code-direct governance parity with MCP/A2A/CLI. |
| **Browser Rich-Text Editor Adapter** | TypeScript | Browser-host editor example with a dedicated local executor and ACL guard (exhibits governance divergence) | **Transition to reference maintenance with explicit semantic caveat.** Label its custom executor/ACL semantics clearly; if updated for Core `0.35` browser compatibility, verify unified gate, preflight behavior, and pure browser bundle output. |

---

## See Also

- [APCore Kit 0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md)
- [Packages and Imports](../reference/packages.md)
- [Rename to APCore Kit](rename-to-apcore-kit.md)
- [Upgrade to the Unified SDK](unified-sdk.md)
