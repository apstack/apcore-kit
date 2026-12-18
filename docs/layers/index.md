---
description: "Map of the APCore Kit 0.3 host layers: core re-export, config, runtime, ops, toolkit, packs, and explicit app composition, including shared seams and dependency direction."
---

# Host Layers

`apcore-kit` is one package per language that contains a Core re-export, optional
host layers, and caller surfaces. Host layers depend only downward toward Core and
never import caller surfaces.

```text
core (re-export of apcore)
  config      runtime
      \          /
       toolkit  ops
            \   /
             app (explicit composition)
```

## Layer map

| Layer | Responsibility | May depend on | Current reference |
| --- | --- | --- | --- |
| `core` | Exact re-export of `apcore` / `apcore-js` | Core only | [Core re-export](core.md) |
| `config` | YAML/ENV Config Bus and official YAML ACL rule engine | `core` | [Config Bus](../spec/config.md) · [ACL Rule Engine](../spec/acl-rule-engine.md) |
| `runtime` | `AsyncTaskManager`, in-memory `EventEmitter`, resilience guards/drivers, `ManagedReloader` | `core` | [Runtime](../spec/runtime.md) · [Events](../spec/events.md) |
| `ops` | `system.*` modules, metrics/Prometheus renderer, structured logging, usage export | `core`; optional `config`, `runtime` | [Observability](../spec/observability.md) · [System Modules](../spec/system-modules.md) |
| `toolkit` | Shared authoring/metadata layer: scanners, discovery, bindings, schema loading, display overlays, formatters, writers, shared `openai_strict`, device auth | `core`; optional `config` | [Toolkit overview](../toolkit/index.md) · [Discovery spec](../spec/toolkit-discovery.md) · [Binding spec](../spec/toolkit-bindings.md) |
| `packs` | Signed pure-data asset distribution and Pack lifecycle | `core`; optional `toolkit` metadata-only bridge | [Packs overview](../packs/index.md) · [Scope](../packs/scope.md) |
| `app` | Explicit host composition over opted-in `config`, `runtime`, `ops`, and `toolkit` | `core`; optional `config`, `runtime`, `ops`, `toolkit` | [App composition](app.md) |

## Shared seams

- **Toolkit is shared by `app` and every caller surface.** It owns scanning,
  discovery, `.binding.yaml` loading, `SchemaLoader`/`FileRefResolver`, display
  overlays, surface formatters, output writers, and the lightweight
  `openai_strict` compatibility validator consumed by both `BindingLoader` and the
  gated MCP OpenAI converter.
- **Ops and Toolkit never import each other.** `ops` owns the Prometheus renderer
  and `toolkit` owns the callback-based HTTP listener; only `app` or the host wires
  the callback.
- **Config and Runtime never import each other.** `config` owns YAML/ENV and ACL;
  `runtime` owns background tasks, events, resilience, and managed reload.
- **Packs uses Toolkit only through the metadata-only `ScannedModule` entry point.**
  Binding pack metadata to executable runtime callables remains a separate trusted
  host step.
- **No upward imports or cycles.** Host layers and `app` never import `mcp`, `a2a`,
  `cli`, or each other's forbidden dependencies; caller surfaces must not depend on
  `app`, on each other, or on `packs`.

The normative dependency matrix, current layer split, and isolation rules are in the
[0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md). Exact
extras, subpaths, and Cargo features are in
[Packages and imports](../reference/packages.md).

## Toolkit capability pages

- [Discovery and scanning](toolkit-scanning.md)
- [Bindings and schema loading](toolkit-bindings.md)
- [Surface formatting](toolkit-formatting.md)
- [Display overlay](toolkit-display-overlay.md)
- [OpenAPI scanner and extraction](toolkit-openapi.md)
- [Output writers and HTTP proxy](toolkit-writers.md)
- [Device authorization](toolkit-device-auth.md)
- [AI metadata enhancement](../toolkit/ai-enhancement.md)

## Related pages

- [Packages and imports](../reference/packages.md) — exact Python extras, TypeScript
  subpaths, Rust features, and import paths.
- [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) — DAG,
  layer boundaries, and install isolation.
- [Core 0.35 & Kit 0.3 Migration Guide](../migration/core-0.35-kit-0.3.md) — moved and
  retired APIs.
