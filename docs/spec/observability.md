---
description: "Observability specification for apcore-kit/ops and Core perception/: structured logging, metrics and Prometheus export, usage collection/export, W3C trace propagation, and x-sensitive redaction boundaries migrated from apcore PROTOCOL_SPEC §10."
---

# Observability Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC §10
> in the 0.35 / 0.3 split.
> **Split ownership:**
> - **Core `perception/`** keeps the opt-in, pure-memory `ErrorHistory`,
>   `UsageCollector`, and `ThresholdAlertObserver`.
> - **Core protocol** keeps W3C `trace_id` propagation and `x-sensitive` redaction.
> - **`apcore-kit/ops`** owns structured logging (`ContextLogger`,
>   `LoggingObserver`), metrics (`MetricsCollector`, `MetricsObserver`,
>   Prometheus rendering), and usage export (`UsageObserver`,
>   `NoopUsageExporter`, `PeriodicUsageExporter`). The Kit observers implement
>   Core's Step 11 `OutcomeObserver`.
> - **Retired:** bundled OTLP/tracing middleware, span processors, sampling policy,
>   `StorageBackend`, and span-naming rules. Hosts use their own OpenTelemetry SDK and
>   an `AuditSink` for durable governance records.

## 1. Tracing

Tracing instrumentation and export are host responsibilities. Kit ships no OTLP
exporter, sampling policy, or span-name registry.

What remains protocol-level:

- Core generates a W3C-compatible `trace_id` and propagates `traceparent`
  (PROTOCOL_SPEC §10.5).
- Child calls inherit the parent trace ID unchanged.
- Observers and the audit contract carry protocol-level invocation data; a host
  tracing SDK may attach spans around those boundaries.

The former `observability.tracing.*` configuration and its middleware are retired.
Configure the host SDK directly and pass the parsed W3C context through Core.

## 2. Structured Logging

Kit provides `ContextLogger` and `LoggingObserver`, a Step 11 `OutcomeObserver`.

Logging shape:

```yaml
logging:
  levels: [trace, debug, info, warn, error, fatal]
  format:
    timestamp: "ISO 8601"
    level: string
    message: string
    trace_id: string
    module_id: string
    extra: object
```

Rules:

1. Levels are the six names above.
2. The record carries the protocol correlation fields when available: `trace_id`,
   `module_id`, and any caller/target IDs the surface provides.
3. Sensitive values **MUST** be redacted before emission. The Kit logging observer
   **MUST** log only the settled, redacted fields (`redacted_inputs` /
   `redacted_output`) delivered by Core's Step 11 observation, never raw
   `inputs` / `output` (D-131).
4. A field marked `x-sensitive` **MUST NOT** appear unredacted, whether or not a
   redaction configuration was supplied.
5. Configured redaction (`obs.redaction.sensitive_keys`, `obs.redaction.regex_patterns`,
   `obs.redaction.replacement`, `obs.redaction.max_regex_scan_length`) is part of the
   same union as the schema rule. Its key contract is in the
   [Configuration Specification](config.md#1061-configured-redaction-rules-obsredaction);
   the algorithm remains Core PROTOCOL_SPEC §10.6.

The logging sink (stdout, file, collector) is a host choice. Kit does not own rotation,
durable storage, or remote shipping.

## 3. Metrics

Kit provides an in-memory `MetricsCollector`, a `MetricsObserver` (a Step 11
`OutcomeObserver`) that records call outcomes, and a Prometheus text renderer. It does
not push metrics or own a scrape endpoint; a host wires the renderer into an HTTP
listener (for example the toolkit's callback-based `prometheus-server`).

Canonical metric names and labels:

```yaml
metrics:
  - name: "apcore_module_calls_total"
    type: counter
    labels: [module_id, status]

  - name: "apcore_module_duration_seconds"
    type: histogram
    labels: [module_id]

  - name: "apcore_module_errors_total"
    type: counter
    labels: [module_id, error_code]
```

Rules:

1. `apcore_module_calls_total` counts every completed invocation, labelled by module and
   outcome (`success` / error status).
2. `apcore_module_duration_seconds` records invocation duration as a histogram.
3. `apcore_module_errors_total` counts failures by module and Core wire error code.
4. The collector is bounded and in-memory. No `StorageBackend` or exporter
   abstraction is part of the contract.
5. Prometheus output follows the text exposition format; the Kit renderer returns a
   string and performs no I/O.

The former `observability.metrics.*` configuration keys are deprecated and have no
effect. A host constructs the collector and observer explicitly.

## 4. Usage Collection and Export

Usage tracking is split:

- **Core `perception/UsageCollector`** records per-module calls, errors, latency
  samples, callers, and hourly buckets. It is opt-in, bounded, pure-memory.
- **Kit `ops`** consumes collector snapshots through the public read API for
  `system.usage.summary` / `system.usage.module` and for export.
- **Exporters** (`NoopUsageExporter`, `PeriodicUsageExporter`) are host-selected and
  live in Kit. Durable storage is a host concern.

```yaml
usage:
  storage: "in-memory"
  bucket_duration: "1h"
  per_module:
    - call_count: counter
    - error_count: counter
    - latency_ms: histogram
    - last_called_at: timestamp
  aggregate:
    - total_calls: counter
    - total_errors: counter
    - avg_latency_ms: gauge
```

Rules:

1. Call data is recorded by Step 11 `OutcomeObserver`s (for example `UsageObserver`);
   it **MUST NOT** alter execution outcome.
2. Buckets are UTC and hourly; the `system.usage.*` output contract is normative in the
   [System Module Specification](system-modules.md#usage-module-output-contract).
3. `PeriodicUsageExporter` emits on a host-supplied interval and **MUST NOT** block or
   fail the call path.
4. `NoopUsageExporter` is the explicit no-export choice, not the absence of a decision.
5. Core's snapshot shapes remain provisional until Core Gate C-5; Kit isolates any wire
   projection from unstable internal fields.

## 5. Trace ID and Redaction (Core-Retained)

These are **not** moved to Kit:

- **Trace ID format** — 32 lowercase hex characters, W3C-compatible; all-zero and
  all-`f` are reserved and rejected. Invalid inbound `traceparent` values cause a fresh
  ID and a warning, never a rejected request. Normative text: Core PROTOCOL_SPEC §10.5.
- **`x-sensitive` redaction** — schema-driven, following local `$ref`, combinators, and
  declared dialects, with cycle-safe traversal. Normative algorithm: Core PROTOCOL_SPEC
  §10.6.

Kit's obligations at these boundaries:

1. The logging and capture surfaces apply the **same** schema + configured rules.
2. Configured redaction keys are read from the Config Bus (`obs.redaction.*`).
3. Protected correlation fields (`trace_id`, `span_id`, `caller_id`, `module_id`,
   `target_id`) are never redacted by name/value rules, at any depth.
4. A redaction regex that fails to compile produces a load-time diagnostic and
   `validate_config()` reports it; it is never silently dropped.
5. The capture point uses the configured rules when available, otherwise the documented
   default `sensitive_keys` list — never "no redaction".

## 6. Retired Surfaces

The following are retired and **MUST NOT** be reintroduced as Core or Kit APIs:

- bundled OTLP/trace processor and `observability.tracing.*` middleware;
- sampling strategy configuration;
- span naming conventions;
- `StorageBackend` and usage persistence abstractions;
- `observability.metrics.exporter` and `observability.tracing.*` keys;
- external webhook subscribers and event-layer circuit breakers (see the
  [Event System Specification](events.md)).

Hosts that need these behaviours integrate their own SDK or transport.

## Related Specifications

- [Configuration and Config Bus Specification](config.md)
- [System Module Specification](system-modules.md)
- [Runtime Specification](runtime.md)
- [Event System Specification](events.md)
- Core PROTOCOL_SPEC §10.5 (trace ID) and §10.6 (`x-sensitive` redaction)
- Core `perception/` (ErrorHistory, UsageCollector, ThresholdAlertObserver)
