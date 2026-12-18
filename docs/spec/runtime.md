---
description: "Normative apcore-kit/runtime specification for background module execution: AsyncTaskManager lifecycle, task states, cancellation, retention, capacity limits, and error codes migrated from apcore PROTOCOL_SPEC §5.8."
---

# Runtime Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC §5.8
> (Async Module Specification) in the 0.35 / 0.3 split.
> **Core boundary:** `apcore` owns `Executor`, `Context`, `CancelToken`, invocation,
> cancellation propagation, and audit settlement. `apcore-kit/runtime` owns background
> task submission, stores, retention, and the reaper.
> **Implementation:** `runtime/async_task` in Python, TypeScript, and Rust.

## 1. Scope

`AsyncTaskManager` turns a long-running module invocation into an addressable task. The
manager itself is transport-neutral: MCP, A2A, CLI, and host applications call the same
surface and are responsible for exposing task IDs over their own protocols.

The runtime layer **MUST NOT**:

- bypass Core's `Executor` — every task execution goes through `call_async`;
- treat a cancellation request as proof that the module stopped;
- unload module code while an execution is still active;
- persist task state itself unless a host injects a `TaskStore`.

## 2. Task State Machine

States:

| State | Meaning |
|---|---|
| `pending` | Submitted and waiting for a concurrency slot (or retry backoff) |
| `running` | Executing through Core |
| `completed` | Finished successfully |
| `failed` | Finished with an error |
| `cancelled` | Cancellation was requested and acknowledged |

```text
           submit()
  idle ─────────────▶ pending ─────────────▶ running
                          ▲                     │
                          │                     ├──▶ completed
                          │                     ├──▶ failed
                          │                     └──▶ cancelled
                          └── retry backoff ────┘
```

Rules:

1. `pending → running` happens only after a concurrency slot is acquired.
2. `running → completed | failed | cancelled` is terminal.
3. A terminal `TaskInfo` **MUST NOT** transition again. Resubmitting a module creates
   a **new** task with a new `task_id`; it never revives the old record.
4. A retry backoff keeps the task in `pending`; the historical `retrying` status is
   retired (a deprecated alias may remain for one release).
5. `idle` is not persisted; it is the absence of a task record.

## 3. Task Record

`TaskInfo` is the cross-language record returned by status and list APIs:

| Field | Type | Meaning |
|---|---|---|
| `task_id` | string | UUID v4 allocated at submission |
| `module_id` | string | Canonical module ID |
| `status` | enum | One of the five states above |
| `submitted_at` | number | Unix timestamp |
| `started_at` | number \| null | When execution began |
| `completed_at` | number \| null | When the terminal state was written |
| `result` | any | Module output on success |
| `error` | string \| null | Failure message |
| `retry_count` | integer | Retries already attempted |
| `max_retries` | integer | Configured retry budget |
| `audit_diagnostic` | object \| null | Core audit recovery payload, when available |
| `audit_error_code` | string \| null | Core error code associated with the diagnostic |
| `result_projected` | boolean | Whether `result` was projected for redaction before persistence |

Status and list methods return **snapshots**, not live handles. Mutating a returned
`TaskInfo` **MUST NOT** change manager state.

## 4. Manager Surface

| Operation | Contract |
|---|---|
| `submit(module_id, inputs, context?, retry_policy?)` | Returns `task_id` immediately after creating a `pending` record. Admission is serialized so concurrent submits cannot overshoot `max_tasks`. |
| `get_status(task_id)` / `get_status_async(task_id)` | Returns the current `TaskInfo` snapshot, or null when unknown. |
| `cancel(task_id)` | Requests cooperative cancellation through the task's `CancelToken`, awaits the local task where applicable, and records `cancelled`. Returns whether the task was active. |
| `list_tasks(status?)` / `list_tasks_async(status?)` | Returns snapshots, optionally filtered by status. |
| `cleanup(max_age_seconds)` | Deletes terminal records older than the age and returns the count removed. |
| `shutdown()` | Stops the reaper and cancels every active task, attempting every cancellation before re-raising the first failure. |
| `start_reaper(ttl_seconds, sweep_interval_ms)` | Starts periodic cleanup and returns a handle; `stop()` is idempotent. |

Concurrency and capacity:

- `max_concurrent` bounds simultaneously executing tasks.
- `max_tasks` bounds active task records in `pending` or `running` state. A submit
  at capacity **MUST** fail with `TASK_LIMIT_EXCEEDED`. Completed, failed and
  cancelled records do not consume capacity. The host controls terminal record
  retention through cleanup, the reaper or its store's retention policy.
- A `TaskStore` may be injected for external persistence. A store failure surfaces as
  `TASK_STORE_UNAVAILABLE`.
- `REAPER_ALREADY_RUNNING` is returned when a reaper is already active.

Retention defaults: terminal tasks are removed after one hour, and the reaper sweeps
every five minutes. Both values are configurable per manager; a host may also call
`cleanup()` directly.

## 5. Cancellation and Audit

Cancellation is **cooperative**:

1. `cancel()` raises the task's `CancelToken` and awaits the local execution.
2. A module that observes the token exits with a cancellation error; the record becomes
   `cancelled`.
3. If the module has already completed, cancellation reports no active task and does not
   rewrite the terminal result. This holds even while the terminal record is still being
   retried against an unavailable store: the manager keeps the determined outcome in
   recovery and cancellation neither overwrites it nor interrupts its persistence.
   `shutdown()` makes a final persistence attempt for such outcomes. A read failure
   preserves the outcome for recovery. If the store rejects the completed result write,
   the manager rechecks the record for a committed outcome before attempting to write a
   lightweight `failed` terminal record. If final persistence fails, `shutdown()` stops
   the local workers, reports the store error, and retains the outcome for a later retry.

The manager preserves the Core audit diagnostic attached to the failed attempt (when
present) so a surface can distinguish governance failures from ordinary module errors.
It does **not** re-audit; Core's fixed 11-step PEP pipeline remains the audit authority.
When `AsyncTaskManager` owns retry scheduling, nested retry inside inner callers **MUST**
be disabled, and automatic retries **MUST** be suppressed whenever `execution_state` is
`executed` or `unknown`, `commit_state` is not `not_applicable`/`not_started`, or any
audit failure occurred (even if the target module declares `idempotent=true`).
`CircuitBreaker` integrates as a Step 8 reversible `AdmissionGuard` (partition/module/caller
scoped, single half-open probe, `record_outcome` at `settle_once`, `release_capacity` at
`release_once`); legacy `CircuitBreakerMiddleware`, `RetryMiddleware`, and `RetrySignal`
are retired.

## 6. Error Codes

| Code | Trigger |
|---|---|
| `TASK_LIMIT_EXCEEDED` | `max_tasks` reached |
| `TASK_STORE_UNAVAILABLE` | Injected store cannot read/write |
| `REAPER_ALREADY_RUNNING` | `start_reaper` called twice |
| `CIRCUIT_BREAKER_OPEN` | `CircuitBreakerGuard` rejects a task call |
| `ASYNC_TASK_NOT_FOUND` | Surface asks about an unknown task ID |
| `ASYNC_CAPACITY_EXCEEDED` | Surface-level capacity refusal |
| `ASYNC_MODULE_NOT_ASYNC` | MCP bridge submits a module without an async hint |

The `ASYNC_*` codes are registered by the runtime/MCP boundary; Core does not own them.

## 7. Migrated Core Requirements

The former Core section required async modules to declare a `submit` / `get_status` /
`cancel` interface and a state machine. In 0.3 those obligations are split:

- **Core** still requires a module invocation to be a `Module` with schemas; an async
  task is still an ordinary `Executor.call_async` underneath.
- **Runtime** owns the state machine, IDs, status, cancellation, retention, and
  capacity. A module does not implement task bookkeeping itself.
- **Surfaces** (MCP, A2A, CLI) map their own meta-tools/endpoints onto this manager and
  own the wire envelope. See the MCP async task bridge for that mapping.

## 8. Resilience and Diagnostic Extensions

APCore Kit `0.3.0` has no editable middleware chain. `CircuitBreakerMiddleware`,
`RetryMiddleware`, `LoggingMiddleware`, `builtin_middleware_factories`, and
`MiddlewareFactoryRegistry` are retired. Resilience and diagnostics are expressed as
typed Core extensions: Step 8 `AdmissionGuard`, the outer `OuterRetryDriver`, and
Step 11 `OutcomeObserver`. `runtime` still imports neither `config` nor any surface
layer.

### 8.1 Circuit breaker

`CircuitBreakerGuard` implements Core's Step 8 `AdmissionGuard` and keeps a rolling
window per `(partition_id, module_id, caller_id)`:

| Option | Default | Meaning |
|---|---|---|
| `open_threshold` | `0.5` | Error ratio that opens the circuit |
| `recovery_window_ms` | `30000` | Time before an open circuit becomes half-open |
| `window_size` | `20` | Rolling sample count |
| `min_samples` | `5` | Samples required before the ratio is considered |

States are `closed`, `open`, and `half_open`. `acquire` rejects an open circuit with
`CIRCUIT_BREAKER_OPEN` before dispatch. A half-open circuit admits exactly one probe;
the permit's `record_outcome` closes or reopens it, and `release_capacity` frees the
probe slot. A pre-dispatch abort (`dispatched == false`) **MUST NOT** enter the window.
State changes may emit `apcore.circuit.opened` / `apcore.circuit.closed` when an emitter
is configured. The legacy `CircuitBreakerBuilder` and `CircuitBreakerMiddleware` are not
reachable from the public API.

### 8.2 Outer retry

`OuterRetryDriver` sits outside the execution chain and is default-off. It redispatches
**only** a call that is both:

1. confirmed to have stopped before dispatch — Core recovery metadata
   `execution_state == "not_executed"`; and
2. explicitly `retryable == true`.

A call whose `execution_state` is `"executed"` or `"unknown"` **MUST NOT** be
redispatched: the side effect may already have happened. A permitted retry re-enters
from Step 1 with a fresh attempt ID and pre-dispatch audit intent, after the previous
attempt's audit has settled.

`OuterRetryConfig`:

| Field | Default | Meaning |
|---|---|---|
| `max_retries` | `3` | Additional attempts |
| `strategy` | `exponential` | `exponential` or `fixed` |
| `base_delay_ms` | `100` | Initial delay |
| `max_delay_ms` | `5000` | Exponential cap |
| `jitter` | `false` | Randomise the delay (opt-in) |

`fixed` uses `base_delay_ms` every time; `exponential` doubles per attempt up to the
cap. When `jitter` is enabled, it multiplies the delay by a value in `[0.5, 1.5)`.

### 8.3 Logging

`LoggingObserver` implements Core's Step 11 `OutcomeObserver`. It receives only the
settled, redacted outcome; it **MUST NOT** receive raw inputs or outputs and **MUST NOT**
alter the result. It does not own sinks, rotation, or remote shipping. Mandatory audit
remains Core's `AuditSink`; the observer is diagnostic only.

### 8.4 Priority and factories

Middleware ordering, priorities, and factory registries no longer exist. The former
tracing middleware and tracing keys are retired (see the
[Observability Specification](observability.md#1-tracing)).

## Related Specifications

- [Toolkit Discovery Specification](./toolkit-discovery.md)
- [Toolkit Binding Loader Specification](./toolkit-bindings.md)
- [Configuration and Config Bus Specification](./config.md)
- [Event System Specification](./events.md)
- [Kit 0.3 Architecture §4.3 runtime](0.3-layer-architecture.md#43-runtime-managed-execution-resilience-and-reload-layer)
- [MCP Async Task Bridge](../mcp/features/async-task-bridge.md)
- Core PROTOCOL_SPEC §5.6 (Module Interface) and §5.9 (Inter-module Communication)
