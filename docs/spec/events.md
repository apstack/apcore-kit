---
description: "Event system specification for apcore-kit/runtime: canonical event type names, ownership prefixes, retired subscriber machinery, and A25 pattern matching migrated from apcore PROTOCOL_SPEC §9.16."
---

# Event System Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC
> §9.16 in the 0.35 / 0.3 split.
> **Ownership:** `apcore-kit/runtime` owns the minimal in-memory `EventEmitter`.
> External subscribers (`SubscriberFactory`, HTTP webhooks, per-subscriber circuit
> breakers, dead-letter delivery) are **retired**. Core emits thin observer callbacks;
> hosts that need durable delivery attach an `AuditSink` or their own transport.
> **Implementation:** `apcore_kit.runtime.events`, `apcore-kit/runtime`,
> `apcore_kit::runtime`.

## 9.16 Event Type Naming Convention and Canonical Definitions {#916-event-type-naming-convention-and-canonical-definitions}

!!! info "Layer ownership"
    This document is the normative `apcore-kit/runtime` event specification.
    Core emits thin observer callbacks; Kit provides the minimal in-memory
    `EventEmitter`. External subscribers, HTTP webhooks, per-subscriber circuit
    breakers, and durable dead-letter delivery are retired and **MUST NOT** be
    reintroduced. See the [0.35 Migration Ledger](https://apcore.apstack.org/spec/0.35-migration-ledger/).

This section defines the canonical event type names, their payload contracts, and the naming convention for the ecosystem. Each event type names exactly one event with one payload shape.

### 9.16.1 Naming Convention {#9161-naming-convention}

Event type names **MUST** use dot-namespaced format. The prefix identifies ownership:

| Prefix | Owner | Examples |
|--------|-------|---------|
| `apcore.*` | Core framework | `apcore.registry.module_registered`, `apcore.config.updated` |
| `apcore-mcp.*` | apcore-mcp | `apcore-mcp.tool_called` |
| `apcore-a2a.*` | apcore-a2a | `apcore-a2a.task_submitted` |
| `apcore-cli.*` | apcore-cli | `apcore-cli.command_invoked` |
| `workflow.*` | Workflow | `workflow.step_completed` |
| Custom | Third-party | `billing.invoice_generated` |

The `apcore.*` prefix is reserved. Ecosystem packages **MUST NOT** emit events with this prefix.

### 9.16.2 Canonical Core Event Types {#9162-canonical-core-event-types}

The following are the canonical event type names, payload keys, and severity for all events emitted by apcore SDKs. Implementations **MUST** use these names, and **MUST NOT** emit the retired names in the second column. Each retired name either named two different events with different payloads (`module_health_changed`, `config_changed`), and is replaced by one canonical name per event, or broke the `apcore.<subsystem>.<event>` convention, where the subsystem segment names the **emitter**: registry events belong to `apcore.registry.*`, not `apcore.module.*`, and the threshold events belong to `apcore.health.*` — the Core health-monitoring `ThresholdAlertObserver`, which replaced the retired `PlatformNotifyMiddleware` — because `error` and `latency` are categories, not subsystems. [features/event-system.md](https://apcore.apstack.org/features/event-system/#deprecation-legacy-event-names) lists each retired name with its replacement.

| Canonical Name | Retired name | Severity | Emitted by | Payload Keys |
|----------------|--------------|----------|------------|--------------|
| `apcore.registry.module_registered` | `module_registered`, `apcore.module.registered` | `info` | Registry bridge | `module_id` |
| `apcore.registry.module_unregistered` | `module_unregistered`, `apcore.module.unregistered` | `info` | Registry bridge | `module_id` |
| `apcore.registry.module_drain_started` | — | `info` | Registry | `operation_id`, `reason_kind`, `drain_timeout_ms` |
| `apcore.registry.module_drain_timed_out` | — | `warn` | Registry | `operation_id`, `reason_kind`, `action`, `active_count` |
| `apcore.registry.module_drain_recovered` | — | `info` (ready) / `error` (unavailable) | Registry | `operation_id`, `abort_reason`, `outcome` |
| `apcore.registry.module_reload_failed` | — | `error` | Registry | `operation_id`, `phase`, `error_code`, `compensation` |
| `apcore.client.shutdown_resources_completed` | — | `info` (completed) / `error` (failed) | APCore client | `operation_id`, `registry_outcome`, `forced_count`, `failure_count` |
| `apcore.module.toggled` | `module_health_changed` (toggle usage) | `info`/`warn` | `system.control.toggle_feature` | `module_id`, `enabled` |
| `apcore.module.reloaded` | `config_changed` (reload usage) | `info` | `system.control.reload_module` | `module_id`, `previous_version`, `new_version` |
| `apcore.config.updated` | `config_changed` (key-update usage) | `info` | `system.control.update_config` | `key`, `old_value`, `new_value` |
| `apcore.config.reloaded` | — | `info` | `system.control.reload_module` with `reload_config: true`, in an implementation that offers it (D-44) | `reason` |
| `apcore.health.error_threshold_exceeded` | `apcore.error.threshold_exceeded` | `error` | No 0.3 SDK emitter (`ThresholdAlertObserver` delivers `on_alert` callbacks) | `module_id`, `error_rate`, `threshold` |
| `apcore.health.latency_threshold_exceeded` | `apcore.latency.threshold_exceeded` | `warn` | No 0.3 SDK emitter (`ThresholdAlertObserver` delivers `on_alert` callbacks) | `module_id`, `p99_latency_ms`, `threshold` |
| `apcore.health.recovered` | `module_health_changed` (recovery usage) | `info` | No 0.3 SDK emitter (`ThresholdAlertObserver` delivers `on_alert` callbacks) | `module_id`, `error_rate` |
| `apcore.approval.decision` | — | `info` (approved/pending) / `warn` (rejected/timeout) | Approval Gate (§7) | `module_id`, `status`, `approved_by`, `reason`, `approval_id` (non-secret `audit_id` or null), `trace_id` |
| `apcore.policy.override` | — | `info` | Approval Gate (§7) | `module_id`, `pattern`, `requires_approval`, `destructive`, `needs_approval`, `reason`, `trace_id` |
| `apcore.acl.denied` | — | `warn` | ACL Check (§6) | `module_id`, `caller_id`, `reason`, `trace_id` |
| `apcore.acl.audit` | — | `observability`-independent: the ACL file's `audit.log_level`, default `info` | ACL Check (§6) — the **default sink** of §6.3.2 only, never a supplied callback | all thirteen §6.3.1 `AuditEntry` fields, under their `snake_case` wire names |
| `apcore.stream.post_validation_failed` | — | `error` | Executor (streaming Phase 3) | `error_type`, `message`, `trace_id` |
| `apcore.registry.module_load_failed` | — | `error` | Registry | `module_id`, `callback_name`, `error_type`, `error_message` |
| `apcore.circuit.opened` | — | `warn` | `CircuitBreakerGuard` / `CircuitBreakerPermit` | `module_id`, `caller_id`, `error_rate` |
| `apcore.circuit.closed` | — | `info` | `CircuitBreakerGuard` / `CircuitBreakerPermit` | `module_id`, `caller_id`, `error_rate` |
| `apcore.subscriber.circuit_opened` | — | `warn` | Event delivery (per-subscriber breaker) | `subscriber_id`, `subscriber_type`, `consecutive_failures` |
| `apcore.subscriber.circuit_closed` | — | `info` | Event delivery (per-subscriber breaker) | `subscriber_id`, `subscriber_type`, `recovery_attempt` |
| `apcore.event.delivery_failed` | — | `error` | Event bus (dead-letter path) | `subscriber_type`, `subscriber_id`, `original_event`, `error`, `attempt_count`, `timestamp` — the full payload is specified in [features/event-system.md](https://apcore.apstack.org/features/event-system/#dead-letter-event-apcoreeventdelivery_failed) § Dead-Letter Event on Permanent Failure, which is authoritative |

The `apcore.health.*` names remain canonical, but the retired `PlatformNotifyMiddleware` is
not shipped in `0.3.x`: Core's `ThresholdAlertObserver` delivers threshold transitions through
its `on_alert` callback rather than an `EventEmitter`. Circuit events are emitted by
`CircuitBreakerGuard` (through its `CircuitBreakerPermit`) when an emitter is configured.

The payloads of `apcore.subscriber.circuit_opened` and `apcore.subscriber.circuit_closed` **MUST** carry
`subscriber_id`, the ID of the subscriber whose breaker changed state, beside `subscriber_type`: two
subscribers of one type are otherwise indistinguishable (D-145).

> **Governance events.** `apcore.approval.decision`, `apcore.policy.override`, and `apcore.acl.denied` make the governance chain (ACL → policy → approval) observable on the event bus. They are emitted **only** when an event emitter is configured, are best-effort side channels (execution outcome **MUST NOT** depend on their delivery), and follow the skip contract: the approval gate emits `apcore.approval.decision` only when it actually adjudicates (never on a skipped gate), and `apcore.acl.denied` is **NOT** emitted during a dry-run `validate()` preflight. See §7.9 (Execution Policy) for the policy layer that drives `apcore.policy.override`.

### 9.16.3 Event Pattern Matching {#9163-event-pattern-matching}

A subscriber's `event_pattern`, and the `include_events` / `exclude_events` lists of a
`filter` subscriber, are **glob-dialect patterns matched with A25** (§9.2.3) against the
event type, **case-sensitively**. Event types are lower-case by §9.16.1's convention, so a
case fold would change no decision and is not applied.

1. `event_pattern` selects what a subscriber receives. `"*"` — the default — receives
   everything.
2. `include_events`, when present, is an allow-list and is **decisive**: the event is
   forwarded when **any** entry matches and discarded otherwise, and `exclude_events` is
   not consulted. `exclude_events` applies only when `include_events` is absent, and then
   an event matching **any** entry is discarded.
3. **`exclude_events` is why the algorithm has to be named here.** A pattern that fails to
   match means the event is *delivered*, so a matcher that understands fewer
   metacharacters than the operator wrote does not narrow the filter — it **opens** it: a
   subscriber excluding `secret.?vent` would receive that event from a matcher that
   supports only `*`, with nothing to indicate the pattern had not been understood.
   `include_events` fails the safe way round, withholding events instead.
4. A pattern is never rejected and never warned about on syntactic grounds (§9.2.3
   requirement 2).

---
