---
description: "APCore Kit app layer: explicit create_app / createApp / AppBuilder host composition over config, runtime, ops, and toolkit, with zero-arg local behavior and lifecycle methods."
---

# App Composition (`app`)

`app` is the explicit top-level host composition layer. It wires Core with only
the opted-in Kit layers — `config`, `runtime`, `ops`, and `toolkit` — and never
imports `packs`, `mcp`, `a2a`, or `cli`.

- Python: `apcore_kit.app` — `create_app`, `APCoreApp`
- TypeScript: `apcore-kit/app` — `createApp`, `APCoreApp`
- Rust: `apcore_kit::app` (`app` feature) — `AppBuilder`, `APCoreApp`, `create_app`

## Zero-argument local behavior

Zero-argument `create_app()` / `createApp()` / `AppBuilder::local()` is the
zero-config local host:

- zero implicit ACL discovery
- zero config file reads
- zero automatic `system.*` module registration
- direct execution of registered capabilities through Core

Every optional layer must be enabled explicitly through arguments/options, builder
methods, or a supplied Config declaration. For example, `app` does not silently load
`./acl` or append `system.control.*` modules.

## Core interfaces

=== "Python"

    ```python
    from apcore_kit.app import create_app

    # Zero-config local host: no config file I/O, no ACL discovery, no auto sys_modules.
    app = create_app()

    # Explicitly opt into host layers:
    app = create_app(
        config_path="apcore.yaml",   # enables config layer
        enable_metrics=True,         # enables ops metrics observer/collector
        enable_events=True,          # enables runtime EventEmitter
        prometheus_port=9100,        # composes ops metrics with toolkit HTTP listener
    )
    ```

    `APCoreApp` exposes `registry`, `executor`, `config`, `authorizer`, lifecycle
    helpers (`call`, `call_async`, `invoke`, `bind`, `use`), `render_prometheus_metrics()`,
    and `start_shutdown()` / `shutdown()` / `close()`.

=== "TypeScript"

    ```typescript
    import { createApp } from "apcore-kit/app";

    const app = await createApp();
    const governed = await createApp({
      config: { filePath: "apcore.yaml" },
      enableEvents: true,
      enableMetrics: true,
      prometheusServer: true,
    });
    ```

    `CreateAppOptions` carries `config`, `authorizer` / `acl`, `audit`, `registry`,
    `approvalHandler`, `admissionGuards`, `resourceFactories`, `unitOfWorkFactory`,
    `outcomeObservers`, `clock`, and explicit layer flags (`enableAsyncTasks`,
    `enableEvents`, `registerSysModules`, `enableMetrics`, `enableUsage`,
    `enableContextLogging`, `prometheusServer`, `enabledLayers`).

=== "Rust"

    ```rust
    use apcore_kit::app::{AppBuilder, create_app};

    // Zero-config local host
    let app = AppBuilder::local().build()?;

    // Explicit opt-in layers
    let app = AppBuilder::new()
        .with_metrics(true)
        .with_usage(true)
        .with_sys_modules(true)
        .build()?;
    let _ = create_app;
    ```

    `AppBuilder` provides builder methods such as `with_registry`, `with_config`,
    `with_authorizer` / `with_acl`, `with_audit_sink`, `with_approval_handler`,
    `with_admission_guard`, `with_resource_factory`, `with_unit_of_work_factory`,
    `with_outcome_observer`, `with_candidate_loader`, `with_metrics`, `with_usage`,
    and `with_sys_modules`. Built `APCoreApp` exposes `invoke`, `invoke_with_id`,
    `bind`, `registry`, `executor`, and the composed layer components.

## What `app` composes

- **`config`**: Config Bus and ACL `Authorizer`; retired middleware/pipeline keys
  are rejected with `CONFIG_INVALID`.
- **`runtime`**: optional `AsyncTaskManager`, `EventEmitter`, and `ManagedReloader`
  with an injected candidate loader.
- **`ops`**: `system.*` modules, `MetricsCollector` + `MetricsObserver`,
  `ContextLogger` / `LoggingObserver`, `UsageCollector` / `UsageObserver`, and
  usage exporters.
- **`toolkit`**: `BindingLoader`, `SchemaLoader`, and the callback-based Prometheus
  HTTP listener. `app` wires `ops.render_prometheus_metrics` into that listener
  without creating an `ops <-> toolkit` import edge.

## Boundary and common mistakes

- Do not import `packs`, `mcp`, `a2a`, or `cli` from `app`; caller surfaces project
  `app`'s `Registry`/`Executor` from outside.
- Do not expect zero-arg `create_app()` to discover ACLs, load `apcore.yaml`, or
  register `system.*` modules.
- Register typed execution extensions through the app/builder (`app.use(...)`,
  `create_app(...)`, `AppBuilder.use_extension(...)`), not retired middleware
  factory APIs.

## Related pages

- [Host Layers overview](index.md)
- [Config Bus](../spec/config.md) · [Runtime](../spec/runtime.md) · [Observability](../spec/observability.md)
- [Toolkit overview](../toolkit/index.md)
- [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md)
- [Packages and imports](../reference/packages.md)
