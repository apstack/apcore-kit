---
description: "Migration guide from APCore 0.34.x + APCore Kit 0.2.x to APCore 0.35.0 + APCore Kit 0.3.0: resolvable prerelease pairing, bridge release order, compilable 3-language import mappings, Option B npm install guidance, validation host checklists, and framework adapter dispositions."
---

# Migrating to APCore 0.35 & APCore Kit 0.3

This guide explains how to migrate applications, libraries, and framework adapters from **`apcore 0.34.x` + `apcore-kit 0.2.x`** to **`apcore 0.35.0` + `apcore-kit 0.3.0`**.

For the normative target architecture, acyclic consumer-to-dependency DAG, Option B npm install isolation contract, and schema/fixture ledger, see the [APCore Kit 0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) and the sibling [`apcore` 0.35 Core Contracts](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-core-contracts.md) and [`apcore` 0.35 Migration Ledger](https://github.com/apstack/apcore/blob/main/docs/spec/0.35-migration-ledger.md).

---

## 1. Version Pairing, Prerelease Resolution, and Bridge Release Sequence

APStack uses a staged **publish bridge candidates -> cut over and verify rollback -> remove outgoing Core code -> release slim `0.35.0` / `0.3.0` -> freeze `1.0.0`** sequence.

### 1.1 Resolvable Version Requirements Across Registries

Prerelease candidates (`0.3.0-rc.*` / `0.3.0rc*`) MUST declare prerelease-compatible Core bounds so clean consumers can resolve the paired Core candidate from PyPI, npm, and crates.io:

| Stage | Python (PyPI / PEP 440) | TypeScript (npm) | Rust (crates.io) |
| --- | --- | --- | --- |
| **Current Baseline (`0.2.1`)** | `apcore-kit==0.2.1`<br>`apcore>=0.34.1,<0.35` | `apcore-kit@0.2.1`<br>`apcore-js: ^0.34.1` | `apcore-kit = "0.2.1"`<br>`apcore = ">=0.34.1, <0.35"` |
| **Paired Prerelease Bridge / Candidate** | `apcore-kit==0.3.0rc0`<br>`apcore>=0.35.0rc0,<0.36` | `apcore-kit@0.3.0-rc.0` (`next`)<br>`apcore-js: >=0.35.0-rc.0 <0.36.0` | `apcore-kit = "0.3.0-rc.0"`<br>`apcore = ">=0.35.0-rc.0, <0.36.0"` |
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

### 1.2 Execution Sequence (Compatibility Bridge vs Slim Candidate vs `1.0.0` Freeze)

1. **Step 1 — Core Bridge Candidate (`0.35.0-rc.0` / `0.35.0rc0`)**: Core lands typed options, two-phase `Authorizer`, single-use 9-field final-snapshot `ApprovalHandler` (including `version_slot`), `AuditSink` side-effect recovery, public slot-qualified `Registry` generation/lease/`commit_replace` hooks, pure-memory `perception/`, and passes all 6 new Phase 1 conformance fixtures — **without removing `0.34.x` paths yet**. (Before the clean-artifact zero-`js-yaml` gate runs in Step 4, Core moves legacy npm YAML behind a compatibility opt-in or removes it in the slim candidate.)
2. **Step 2 — Kit Bridge Candidate (`0.3.0-rc.0` / `0.3.0rc0`)**: `apcore-kit` lands `config`, `runtime`, `ops`, `app`, deduplicated `toolkit` (`BindingLoader`, shared `openai_strict`, `FileRefResolver`), Option B npm isolation (including `peerDependencies` for `apcore-js` and Node-only `./packs`), transport-only / in-memory `mcp`/`a2a`/`cli` entry points plus gated `mcp/openai`, and migrates all 16 schemas and successor conformance fixtures. Kit's own surfaces stop importing outgoing Core modules. Both bridge artifacts are published as pinned prereleases.
3. **Step 3 — Validation Host Cutover & Rollback Verification (Prerequisite for Removal)**: Validation hosts (see §5) install the exact pinned prerelease pair, migrate imports and features, verify governance/audit behavior, and verify clean lockfile rollback to `0.34.x` / `0.2.x`.
4. **Step 4 — Core Deletion & Slim `0.35.0` / `0.3.0` Release**: **Only after** Step 3 bridge adoption, Kit import isolation, in-memory MCP/A2A/CLI assembly, Core driver and `.github/workflows/conformance-integrity.yml` updates, and rollback evidence pass, Core removes outgoing `0.34.x` code and heavy optional deps (including hard `js-yaml`), Kit retires `core-*` passthroughs and `notify-types`, CI verifies all 11 wheel/tarball/crate install-matrix profiles and records size/memory/hot-path baselines, and slim **`apcore 0.35.0` + `apcore-kit 0.3.0`** ship.
5. **Step 5 — Separate `apcore 1.0.0` Freeze Gate**: Requires **at least two paired `0.35.x` / `0.3.x` candidate cycles**, 100% pass across cross-SDK behavioral gates `C-1` through `C-5` (including provisional `perception/` snapshot stabilization), artifact/telemetry baselines, and all four validation host regressions.

---

## 2. Old-to-New Import and Export Mapping

Every old import below is verified against shipped `apcore 0.34.1` / `apcore-js 0.34.1` / `apcore-kit 0.2.1` exports, and every target example uses exact value and `import type` syntax.

### 2.1 Subsystems Migrated from Core (`apcore` / `apcore-js`) to Kit (`apcore-kit`)

| Subsystem | Language | Shipped Old Import (`0.34.1` / `0.2.1`) | Target New Import (`0.35.0` / `0.3.0`) | Notes |
| --- | --- | --- | --- | --- |
| **`Config` Bus** | Python<br>TypeScript<br>Rust | `from apcore.config import Config`<br>`import { Config } from "apcore-js/config";`<br>`use apcore::config::Config;` | `from apcore_kit.config import Config`<br>`import { Config } from "apcore-kit/config";`<br>`use apcore_kit::config::Config;` | Replaces `apcore_kit.core.config` and `apcore-kit/core/config` |
| **Official `ACL` Rule Engine** | Python<br>TypeScript<br>Rust | `from apcore import ACL, ACLRule`<br>`import { ACL } from "apcore-js";`<br>`import type { ACLRule } from "apcore-js";`<br>`use apcore::acl::{ACL, ACLRule};` | `from apcore_kit.config import ACL, ACLRule`<br>`import { ACL } from "apcore-kit/config";`<br>`import type { ACLRule } from "apcore-kit/config";`<br>`use apcore_kit::config::acl::{ACL, ACLRule};` | `ACLRule` is a TypeScript `interface` (`import type`); `ACL` implements Core's unified two-phase `Authorizer` |
| **Typed `mcp.pipeline` Compiler** | Python<br>TypeScript<br>Rust | `from apcore.pipeline_config import build_strategy_from_config`<br>`import { buildStrategyFromConfig } from "apcore-js";`<br>`use apcore::pipeline_config::build_strategy_from_config;` | `from apcore_kit.config.pipeline import build_strategy_from_config`<br>`import { buildStrategyFromConfig } from "apcore-kit/config";`<br>`use apcore_kit::config::pipeline::build_strategy_from_config;` | Unified public typed seam with canonical prebuilt-`Executor` precedence + startup validation across all 3 SDKs |
| **Declarative YAML Middleware Registry** | Rust | `use apcore::middleware::yaml_config::{MiddlewareChainConfig, MiddlewareConfig, MiddlewareFactory};` | `use apcore_kit::config::middleware::{MiddlewareChainConfig, MiddlewareConfig, MiddlewareFactoryRegistry};`<br>`use apcore_kit::app::register_builtin_middleware_factories;` | `runtime` exports dependency-free factory callbacks only (zero `runtime -> config` edge); `app` registers them into `config`'s registry |
| **`AsyncTaskManager`** | Python<br>TypeScript<br>Rust | `from apcore import AsyncTaskManager`<br>`import { AsyncTaskManager } from "apcore-js/full";`<br>`use apcore::async_task::AsyncTaskManager;` | `from apcore_kit.runtime import AsyncTaskManager`<br>`import { AsyncTaskManager } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::AsyncTaskManager;` | In `0.34.1`, TS `AsyncTaskManager` is exported from `"apcore-js/full"` (not root `"apcore-js"`) |
| **Resilience & Logging Middleware** | Python<br>TypeScript<br>Rust | `from apcore.middleware import CircuitBreakerMiddleware, RetryConfig, RetryMiddleware, LoggingMiddleware`<br>`import { CircuitBreakerMiddleware, RetryMiddleware, LoggingMiddleware } from "apcore-js";`<br>`use apcore::middleware::{CircuitBreakerMiddleware, LoggingMiddleware, RetryConfig, RetryMiddleware};` | `from apcore_kit.runtime.middleware import CircuitBreakerMiddleware, RetryConfig, RetryMiddleware, LoggingMiddleware`<br>`import { CircuitBreakerMiddleware, RetryMiddleware, LoggingMiddleware } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::middleware::{CircuitBreakerMiddleware, LoggingMiddleware, RetryConfig, RetryMiddleware};` | Retry middleware waits for Step 11 audit settlement, suppresses redispatch on `executed` or `unknown`, and uses a fresh `attempt_id` + `intent` on permitted `not_executed` retry |
| **Minimal In-Memory `EventEmitter`** | Python<br>TypeScript<br>Rust | `from apcore.events import EventEmitter`<br>`import { EventEmitter } from "apcore-js/events";`<br>`use apcore::events::EventEmitter;` | `from apcore_kit.runtime.events import EventEmitter`<br>`import { EventEmitter } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::events::EventEmitter;` | In-memory only; webhook subscribers and duplicate event circuit breaker are retired |
| **Managed Reload (`ModuleReloader`)** | Python<br>TypeScript<br>Rust | `from apcore.registry.hot_reload_drain import run_managed_drain`<br>`import { Registry } from "apcore-js/full";` *(calling `registry.reload()`; `ManagedDrainPolicy` was internal)*<br>`use apcore::lifecycle::{ReloadOptions, ReloadTimeoutPolicy};` *(via `Registry::reload` / `safe_unregister`; internal `DrainPlan` was crate-private)* | `from apcore_kit.runtime.reload import ManagedReloader`<br>`import { ManagedReloader } from "apcore-kit/runtime";`<br>`import type { ManagedDrainPolicy } from "apcore-kit/runtime";`<br>`use apcore_kit::runtime::reload::ManagedReloader;` | Refactored to take an injected candidate loader and call public Core slot-qualified generation/lease/conditional-replace APIs only |
| **System Modules, In-Memory `Toggle` & `UpdateConfigModule`** | Python<br>TypeScript<br>Rust | `from apcore.sys_modules.registration import register_sys_modules`<br>`from apcore.sys_modules.control import ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule`<br>`import { registerSysModules } from "apcore-js/sys-modules";`<br>`import { ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule } from "apcore-js/full";`<br>`use apcore::sys_modules::{ReloadModule, ToggleFeatureModule, ToggleState, UpdateConfigModule};` | `from apcore_kit.ops.sys_modules import register_sys_modules, ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule`<br>`import { registerSysModules, ToggleState, ToggleFeatureModule, UpdateConfigModule, ReloadModule } from "apcore-kit/ops";`<br>`use apcore_kit::ops::sys_modules::{ReloadModule, ToggleFeatureModule, ToggleState, UpdateConfigModule};` | In `0.34.1`, TS `ToggleState`/`ToggleFeatureModule`/`UpdateConfigModule`/`ReloadModule` live on `"apcore-js/full"`, while `registerSysModules` is also on `"apcore-js/sys-modules"`; disk `overrides` dropped |
| **Metrics, Prometheus Renderer, `ContextLogger`, `UsageExporter`** | Python<br>TypeScript<br>Rust | `from apcore.observability import MetricsCollector, MetricsMiddleware, render_prometheus_metrics, ContextLogger, ObsLoggingMiddleware, RedactionConfig, UsageExporter, NoopUsageExporter, PeriodicUsageExporter`<br>`import { MetricsCollector, MetricsMiddleware, ContextLogger, ObsLoggingMiddleware, RedactionConfig, renderPrometheusMetrics, NoopUsageExporter, PeriodicUsageExporter } from "apcore-js/observability";`<br>`import type { UsageExporter } from "apcore-js/observability";`<br>`use apcore::observability::{ContextLogger, MetricsCollector, MetricsMiddleware, NoopUsageExporter, PeriodicUsageExporter, render_prometheus_metrics, UsageExporter};` | `from apcore_kit.ops import MetricsCollector, MetricsMiddleware, render_prometheus_metrics, ContextLogger, ObsLoggingMiddleware, RedactionConfig, UsageExporter, NoopUsageExporter, PeriodicUsageExporter`<br>`import { MetricsCollector, MetricsMiddleware, ContextLogger, ObsLoggingMiddleware, RedactionConfig, renderPrometheusMetrics, NoopUsageExporter, PeriodicUsageExporter } from "apcore-kit/ops";`<br>`import type { UsageExporter } from "apcore-kit/ops";`<br>`use apcore_kit::ops::{ContextLogger, MetricsCollector, MetricsMiddleware, NoopUsageExporter, PeriodicUsageExporter, render_prometheus_metrics, UsageExporter};` | `UsageExporter` is a TypeScript `interface` (`import type`); reads Core's provisional `perception/UsageCollector` |
| **Deduplicated `BindingLoader`** | Python<br>TypeScript<br>Rust | `from apcore.bindings import BindingLoader`<br>`import { BindingLoader } from "apcore-js/full";`<br>`use apcore::bindings::BindingLoader;` | `from apcore_kit.toolkit import BindingLoader`<br>`import { BindingLoader, BindingParser, parseBindingDocument } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::BindingLoader;` | In `0.34.1`, TS `BindingLoader` lives on `"apcore-js/full"` (not `"apcore-js/discovery"`); exposes metadata-only scan (`-> ScannedModule`) and trusted direct registration |
| **Shared `openai_strict` Validator** | Python<br>TypeScript<br>Rust | `from apcore.schema.openai_strict import detect_openai_strict_incompatibilities, assert_openai_strict_compatible`<br>`import { detectOpenAiStrictIncompatibilities, assertOpenAiStrictCompatible } from "apcore-js";`<br>`use apcore::schema::openai_strict::{detect_openai_strict_incompatibilities, assert_openai_strict_compatible};` | `from apcore_kit.toolkit.schema import detect_openai_strict_incompatibilities, assert_openai_strict_compatible`<br>`import { detectOpenAiStrictIncompatibilities, assertOpenAiStrictCompatible } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::schema::{detect_openai_strict_incompatibilities, assert_openai_strict_compatible};` | Shared lightweight zero-MCP-dep validator consumed by `toolkit/BindingLoader` (`BINDING_STRICT_SCHEMA_INCOMPATIBLE`) and gated `mcp/openai`; protocol-neutral `to_strict_schema` stays in Core |
| **File `SchemaLoader` & `FileRefResolver`** | Python<br>TypeScript<br>Rust | `from apcore.schema.loader import SchemaLoader`<br>`import { SchemaLoader } from "apcore-js/full";`<br>`use apcore::schema::loader::SchemaLoader;` | `from apcore_kit.toolkit.schema import SchemaLoader, FileRefResolver`<br>`import { SchemaLoader, FileRefResolver } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::schema::{SchemaLoader, FileRefResolver};` | In `0.34.1`, TS `SchemaLoader` lives on `"apcore-js/full"`; Core retains pure in-memory `$ref` cycle (`SCHEMA_CIRCULAR_REF`) and depth (`SCHEMA_MAX_DEPTH_EXCEEDED`) enforcement |
| **Minimal Directory Discovery & TS `compiler`** | Python<br>TypeScript<br>Rust | `from apcore.discovery import scan_extensions, scan_multi_root`<br>`import { createDiscoveryRegistry, createFilesystemDiscoveryPlugin } from "apcore-js/discovery";`<br>`use apcore::registry::DefaultDiscoverer;` | `from apcore_kit.toolkit.discovery import scan_extensions, scan_multi_root`<br>`import { createDiscoveryRegistry, createFilesystemDiscoveryPlugin } from "apcore-kit/toolkit";`<br>`use apcore_kit::toolkit::discovery::DefaultDiscoverer;` | Excludes retired reflection magic (`multi_class`, `entry_point`, `dependencies`, `conflicts`) and OS file watching |
| **Full-Stack Host Composition (`app`)** | Python<br>TypeScript<br>Rust | `from apcore.full import APCore`<br>`import { APCore } from "apcore-js/full";`<br>*(manual builder wiring in Rust `0.34.1`)* | `from apcore_kit.app import create_app`<br>`import { createApp } from "apcore-kit/app";`<br>`use apcore_kit::app::AppBuilder;` | New top-level host composition layer replacing `apcore.full` / `apcore-js/full` implicit assembly; registers `runtime` middleware callbacks into `config` and composes `ops` Prometheus renderer with `toolkit`'s HTTP listener |

### 2.2 Subsystems Staying in Core `0.35` & Disposition of Portable TS Core Subpaths

| Subsystem / Old Subpath | Language | Shipped Old Import (`0.34.1` / `0.2.1`) | Target New Import (`0.35.0` / `0.3.0`) | Disposition & Notes |
| --- | --- | --- | --- | --- |
| **`ErrorHistory` & `ErrorHistoryMiddleware`** | Python<br>TypeScript<br>Rust | `from apcore.observability import ErrorHistory`<br>`from apcore.middleware import ErrorHistoryMiddleware`<br>`import { ErrorHistory } from "apcore-js/full";`<br>`import { ErrorHistoryMiddleware } from "apcore-js";`<br>`use apcore::observability::{ErrorHistory, ErrorHistoryMiddleware};` | `from apcore.perception import ErrorHistory, ErrorHistoryMiddleware`<br>`import { ErrorHistory, ErrorHistoryMiddleware } from "apcore-kit/core/perception";`<br>`use apcore::perception::{ErrorHistory, ErrorHistoryMiddleware};` | **Stays in Core** (pure in-memory, zero `StorageBackend`); in `0.34.1`, TS `ErrorHistory` was on `"apcore-js/full"` and `ErrorHistoryMiddleware` on root `"apcore-js"` (not `"core/observability"`); snapshot shapes provisional until Gate `C-5` |
| **`UsageCollector` & `UsageMiddleware`** | Python<br>TypeScript<br>Rust | `from apcore.observability import UsageCollector, UsageMiddleware`<br>`import { UsageCollector, UsageMiddleware, bucketKey } from "apcore-kit/core/observability";`<br>`use apcore::observability::usage::{UsageCollector, UsageMiddleware};` | `from apcore.perception import UsageCollector, UsageMiddleware`<br>`import { UsageCollector, UsageMiddleware, bucketKey } from "apcore-kit/core/perception";`<br>`use apcore::perception::{UsageCollector, UsageMiddleware};` | **Stays in Core** (pure in-memory, zero `StorageBackend` / `UsageExporter`); `UsageExporter` moves to `apcore-kit/ops` |
| **`ThresholdAlertMiddleware`** *(formerly `PlatformNotifyMiddleware`)* | Python<br>TypeScript<br>Rust | `from apcore.middleware import PlatformNotifyMiddleware`<br>`import { PlatformNotifyMiddleware } from "apcore-kit/core";`<br>`use apcore::middleware::PlatformNotifyMiddleware;` | `from apcore.perception import ThresholdAlertMiddleware`<br>`import { ThresholdAlertMiddleware } from "apcore-kit/core/perception";`<br>`use apcore::perception::ThresholdAlertMiddleware;` | **Stays in Core**; uses `UsageCollector` + `on_alert` callback (zero `MetricsCollector` / `EventEmitter`) |
| **Portable `./core/context-keys`** | TypeScript | `import { REDACTED_OUTPUT } from "apcore-kit/core/context-keys";` | **Unchanged:** `"apcore-kit/core/context-keys"` (mirrors `"apcore-js/context-keys"`) | Remains portable (Browser / Edge / Deno / Node) for Core keys (`REDACTED_OUTPUT`, etc.) |
| **Migrated `RETRY_COUNT_BASE` Context Key** | TypeScript | `import { RETRY_COUNT_BASE } from "apcore-kit/core/context-keys";` | `import { RETRY_COUNT_BASE } from "apcore-kit/runtime";` | Removed from Core's `context-keys` export surface alongside `LOGGING_START`, `METRICS_STARTS`, `TRACING_SAMPLED`, `TRACING_SPANS`; moves with `RetryMiddleware` into `apcore-kit/runtime` |
| **Retired `./core/observability` (Remaining Symbols)** | TypeScript | `TracingMiddleware`, `BatchSpanProcessor`, `SimpleSpanProcessor`, `StdoutExporter`, `InMemoryExporter`, `OTLPExporter`, `createSpan`, `InMemoryObservabilityStore`, `InMemoryStorageBackend` | **Removed** (no Core or Kit replacement) | Replace with standard OpenTelemetry SDK and host storage sinks; `MetricsCollector`, `MetricsMiddleware`, `ContextLogger`, `ObsLoggingMiddleware`, `RedactionConfig`, `DEFAULT_REDACTION_FIELD_PATTERNS`, `renderPrometheusMetrics`, `NoopUsageExporter`, `PeriodicUsageExporter`, `type UsageExporter` move to `apcore-kit/ops` |

### 2.3 Extras, Cargo Features, and TypeScript Option B Install Migration

| Language | Retired in `0.3.0` | New Native `0.3.0` Selection |
| --- | --- | --- |
| **Python** (`pyproject.toml`) | `core-config`, `core-discovery`, `core-events`, `core-observability`, `core-full`; base `PyYAML`; forced `apcore[config,discovery]` on `mcp`/`a2a`/`cli` | Base = `apcore` only; extras: `[config]`, `[runtime]`, `[ops]`, `[toolkit]`, `[openapi]`, `[http-proxy]`, `[auth]`, `[json-schema]`, `[packs]` (`cryptography` + `httpx`), `[app]`, `[mcp]`, `[a2a]`, `[cli]` (in-memory dispatch without `config`/`toolkit`; file discovery opts into `[config,toolkit]`), `[all]` |
| **Rust** (`Cargo.toml`) | `core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-observability`, `core-sys-modules`, `core-full`, `notify-types = "=2.1.0"`, unconditional direct `serde_yaml_ng`/`syn`/`ureq`/`walkdir` | `default = []` (`apcore` only); features: `core-macros`, `config`, `runtime`, `ops`, `toolkit`, `http-proxy`, `openapi`, `device-auth`, `prometheus-server`, `app` (includes `prometheus-server`), `mcp` (transport-only; gated `mcp-openai`), `a2a` (transport-only), `cli` (in-memory dispatch; binary adds `config`/`toolkit`), `all` (shipped Rust features; `packs` deferred to Phase 3 per `docs/packs/srs.md`) |
| **TypeScript** (`package.json` — **Locked Option B**) | Node-only `./core/{full,config,discovery,sys-modules,events,compiler}` & legacy `./core/observability`; hard base `dependencies` on MCP/A2A/Express/Commander/YAML/`uuid`/`@sinclair/typebox` | Single package `apcore-kit` with required `peerDependencies: { "apcore-js": ... }` (plus runtime single-copy `Symbol.for` guard) and optional `peerDependencies` (replacing `uuid` with `node:crypto` `randomUUID` and replacing or peer-gating `@sinclair/typebox`, never relying on hoisting). Install `apcore-js` + `apcore-kit` plus only the peers your subpaths use (e.g., `js-yaml` for `./config` or YAML `./toolkit`; `@modelcontextprotocol/sdk`, `@modelcontextprotocol/node`, `@modelcontextprotocol/server`, `express`, `ajv`, `jsonwebtoken`, `mcp-embedded-ui` for `./mcp`; `@a2a-js/sdk`, `express`, `jsonwebtoken` for `./a2a`; `commander`, `ajv`, `string-width`, `wrap-ansi` for `./cli`). Preserves all non-retired Kit subpaths (including `"node"`-only `./packs` and gated `./mcp/openai`) and all 3 `bin` commands with deterministic missing-peer diagnostics. |

---

## 3. Deprecation Window, Compatibility, and Rollback Guarantees

1. **`apcore-js/core` Compatibility Alias**: `apcore-js` keeps its lightweight `apcore-js/core` export alias through the announced `0.35.x` deprecation window.
2. **Core Re-Export Identity Guarantee**: `apcore_kit.core`, `apcore-kit/core`, and `apcore_kit::core` re-export the exact same runtime objects and types as `apcore` / `apcore-js` (`is` / `===` / Rust type equality), enforced in TypeScript via required `peerDependencies` for `apcore-js` + runtime single-copy guard.
3. **Mandatory Caller-Exposure Remote Governance & Canonical `mcp.pipeline` Precedence**: Every remote, network, multi-tenant, or gateway-exposed surface (`mcp` over HTTP or remote-gateway stdio, `a2a`, HTTP/REST) MUST run in fail-closed Governed Assembly Mode with verified host identity and MUST reject an injected prebuilt `Executor` whose governed posture cannot be established. When YAML `mcp.pipeline` and a prebuilt `Executor` are both present, the explicit `Executor` takes precedence with a structured startup warning, while invalid YAML still fails fast at startup. Legacy compatibility mode is restricted strictly to explicit single-principal in-process local development hosts during the bridge window.
4. **Lockfile Rollback Guarantee**: Validation hosts MUST verify clean rollback to `0.34.x` / `0.2.x` lockfiles (`uv.lock`, `pnpm-lock.yaml`, `Cargo.lock`) before Phase 3 removes any outgoing code from Core.
5. **Retired Subsystems (No Kit Replacement)**:
   - Self-rolled OTLP/Tracing SDK and `StorageBackend` -> standard OpenTelemetry SDKs + host storage via Core `Middleware` / `AuditSink` / `Observer`.
   - OS file-watch auto-reload (`watchdog`, `fs.watch`, `notify`) -> explicit tested reload via `apcore-kit/runtime`'s `ManagedReloader`.
   - Disk-writing `sys_modules/overrides` (`OverridesStore` / `overrides_path`) -> pure in-memory `Toggle` and `UpdateConfigModule` in `apcore-kit/ops`.
   - Webhook event subscribers & duplicate event circuit breaker -> in-memory `EventEmitter` + `CircuitBreakerMiddleware` in `apcore-kit/runtime`.

---

## 4. P0 Governance, Approval, and Audit Behavioral Checklist

Verify every item below before declaring an application migration complete:

- [ ] **Two-Phase `Authorizer` & Caller-Exposure Remote Governance**: Wire `apcore-kit/config`'s `ACL` (or a custom `Authorizer`) so Phase 1 rejects unauthorized callers before schema validation diagnostics, approval prompts, or preview outputs are disclosed, while permitting guarded validation for argument-scoped rules. Confirm every remote, network, multi-tenant, or gateway-exposed surface rejects an injected prebuilt `Executor` whose fail-closed governed posture and verified host identity cannot be established.
- [ ] **Complete 9-Field Single-Use Approval Binding, `ExecutionPolicy` Merge & Step 8 Atomic Lease**: Strip approval credentials in Step 1; enforce expiry and atomic single-use consumption at Step 8 (separating read-only Step 7 verification from Step 8 admission commit); apply all three merged approval sources (live-module OR registry-descriptor `requires_approval`/`destructive`, PLUS `ExecutionPolicy`, PLUS `Authorizer`); bind all 9 fields (`registry_namespace`, `resolved_module_id`, `module_version`, `version_slot`, `registration_generation`, `caller_id`, `identity_projection`, `canonical_args_digest`, `digest_encoding_version`); acquire execution leases strictly in Step 8 (never across `APPROVAL_PENDING` or Step 2/3); and restrict Step 5-only mutation re-entry strictly to argument-only changes where every admission field remains identical (forcing full Step 2/3 re-entry otherwise).
- [ ] **Unified Structured Audit Recovery Across All Terminal Boundaries**: Confirm `AUDIT_RESERVATION_FAILED` (`execution_state: "not_executed"`, `executed: false`) aborts before side effects; confirm post-dispatch audit failures surface Core's exact fields (`audit_id`, `attempt_id`, `trace_id`, `idempotency_key`, `execution_state`, `executed` [`true`/`false`/`null`], `audit_status`, `module_outcome` [`ok`/`error`/`cancelled`/`unknown`], `module_error_code`, effective `retryable: false`) across MCP errors, A2A JSON-RPC `error.data` (`errors.ts`) + failed/cancelled task `metadata` (`executor.ts`), and CLI JSON/stderr; confirm successful `fail_open` invocations preserve their normal result with out-of-band diagnostics; confirm retry middleware waits for Step 11 settlement and never redispatches `executed` or `unknown` attempts; and confirm redeemable credentials never appear in audit or diagnostic payloads.
- [ ] **Transport-Only / In-Memory Surface Assembly**: Where an application constructs its `Registry` in code, confirm `mcp`, `a2a`, and `cli` in-memory entry points start without installing `config`, filesystem discovery, or `ops`, and confirm `mcp/openai` stays independently gated from transport-only `mcp`.

---

## 5. Validation Host Archetype Checklists

`apcore 1.0.0` freezes only after paired `0.35.x` / `0.3.x` candidates pass real-world verification across four distinct host archetypes (covering Rust, Python, TypeScript CLI/MCP, and TypeScript HTTP-framework integration):

### Archetype 1 (Rust) — Subprocess & CLI Governance Host

*Profile:* Multi-entry Rust host projecting the same capability set across native subprocess execution, command shims, direct module calls, MCP, and A2A, where OS process isolation (subprocess sandbox plan) belongs to the host and approval audit hooks observe policy and approval steps.

- [ ] Replace `core-config` feature with native `config` and `runtime` features (`default = []`); migrate `Config`, `ACL`, `LoggingMiddleware`, `RetryConfig`, and `RetryMiddleware` imports from `apcore_kit::core` to `apcore_kit::config` and `apcore_kit::runtime`.
- [ ] Verify legacy approval-audit hooks against the new merged two-phase authorization + single-use approval gate without losing audit correlation or leaking credentials.
- [ ] Verify identical admission, approval, and audit governance for the same capability across native `exec`, shim, direct module call, MCP, and A2A.
- [ ] Verify `preflight` never dispatches side effects, child-call scope/delegation enforcement holds, and host-owned subprocess sandbox failure paths propagate cleanly.

### Archetype 2 (Python) — Multi-Surface Workflow & Task Orchestrator Host

*Profile:* Python host exposing task capabilities across REST, MCP, A2A, and CLI through a shared `Registry` and `Executor`, with domain-owned task ownership checks and transactional submission receipts.

- [ ] Migrate host imports (`Config`, `ACL`, `AsyncTaskManager`, resilience middleware, `ops`) from `apcore` to `apcore-kit` extras (`[config]`, `[runtime]`, `[ops]`, `[mcp]`, `[a2a]`, `[cli]`) and verify base-only / minimal-extra isolation.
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
