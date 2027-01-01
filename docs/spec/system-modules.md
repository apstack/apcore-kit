# System modules and permissions

`apcore-kit/ops` owns the `system.*` catalogue and the permission semantics around it.
Kit's host assembly or the host registers the modules explicitly; Core supplies the
reserved namespace, the privileged registration door, authorization, approval, audit,
and the governance-state accessor.

## 6.6 System Module Permissions {#66-system-module-permissions}

The `system.*` namespace is a **framework-reserved prefix** in Core (PROTOCOL_SPEC
§2.5). Every built-in management module is registered under it. This section defines
the permission model and the read-only accessor that reports whether a host has a
recognised gate in front of the write surface.

### 6.6.1 Registration Restriction {#661-registration-restriction}

System modules **MUST** be registered through Core's privileged registration API
(`register_internal` or the language equivalent). The ordinary registration path
**MUST** reject any `module_id` whose first segment is `system`, because `system` is a
reserved word. A user module therefore cannot impersonate a management module.

Kit's `register_sys_modules` / `registerSysModules` uses that privileged door and
returns the IDs it registered. Registration failures are logged per module by default;
`fail_on_error` / `failOnError` stops at the first failure.

### 6.6.2 Module Classification by Prefix {#662-module-classification-by-prefix}

Adapters (MCP, A2A, CLI, explorer UIs) **SHOULD** classify by `module_id` prefix:

| Prefix | Classification | Nature |
|---|---|---|
| `system.health.*` | Observability | Read-only, no side effects |
| `system.usage.*` | Observability | Read-only, no side effects |
| `system.manifest.*` | Introspection | Read-only, no side effects |
| `system.control.*` | Administration | Write operations — reload, disable, reconfigure |

Adapters **SHOULD NOT** invent parallel classification mechanisms (reserved tags,
environment switches, allowlists keyed on something else). The prefix is canonical and
cannot be forged through the normal registration path.

### 6.6.3 Defense-in-Depth Model {#663-defense-in-depth-model}

Three independent layers stand between a caller and a management module:

```text
Layer 1: Activation and registration
  sys_modules.enabled = false
    -> 0 modules registered
  control disabled (include_control = false, or sys_modules.control.enabled = false)
    -> 7 read modules, no system.control.*
  defaults
    -> 10 modules: 7 read + 3 system.control.*

Layer 2: Authorization
  ACL rules decide who may call a registered module.
  Recommended default for remote surfaces:
    callers: ["@external"], targets: ["system.*"], effect: deny

Layer 3: Approval
  Every system.control.* module declares requires_approval = true.
  Governed execution denies a call that requires approval when no approval
  handler is configured; it never silently executes it.
```

The 0 / 7 / 10 distinction matters to exposure reasoning: seven read-only modules with
no ACL is an information-disclosure question, not a control-plane one. Treating "system
modules are registered" as one state produces warnings on deployments with no write
surface at all.

Kit defaults all four groups to enabled when `register_sys_modules` is called. A host
that wants the read-only surface sets `include_control=False` / `includeControl: false`
(or `sys_modules.control.enabled: false`). Per-group switches
(`sys_modules.health.enabled`, `.manifest.enabled`, `.usage.enabled`, `.control.enabled`)
allow narrower activation.

Adapters and UIs **SHOULD NOT** introduce additional permission switches. The layers
above are sufficient; a fourth adapter-level switch becomes a shadow policy that can
diverge from the ACL actually enforced.

#### 6.6.3.1 Effects of an absent ACL or approval handler {#6631-layers-2-and-3-are-inactive-by-absence}

**Layer 2 — a missing `acl/` path attaches nothing.** When `acl.root` resolves to a
path that does not exist, implementations **MUST** attach no ACL and **MUST NOT**
synthesize an empty `default_effect: deny` policy. An empty deny-all ACL would deny
every inter-module call, breaking every project without an `acl/` directory.
`default_effect: deny` is the default *within a ruleset that exists*, not a default
*for the absence of one* (D-64). Pinned by the
[ACL rule engine specification](acl-rule-engine.md#61-acl-files).

**Layer 3 — a missing approval handler denies a call that requires approval.** The
governed assembly **MUST** reject such a call before module execution. A compatible
legacy policy may select warn-and-continue only for explicitly local compatibility
hosts; it is not a remote-surface option.

#### 6.6.3.2 A configured layer is not necessarily an enforced one {#6632-a-configured-layer-is-not-necessarily-an-enforced-one}

`acl_configured` and `approval_handler_configured` describe **objects attached to an
executor**. They do not prove that a running gate consults them:

- Under **Governed Assembly Mode** (`governed_assembly = true`) the gates are built into
  the engine. Every call passes authorization, approval, and audit; a provider is
  always consulted where its phase applies. Governed mode is mandatory for every
  remote/multi-tenant surface.
- Under **legacy pipeline mode** (`governed_assembly = false`) the gates are pipeline
  steps. A strategy that omits `acl_check` or `approval_gate` does not run that layer
  even when the provider is attached. Some presets (`internal`, `testing`, `minimal`)
  omit both; `performance` omits only middleware steps.

Therefore, for a consumer asking "what is gating this registry?", `acl != null` is not
the answer. "Configured" and "wired into the running pipeline" are independent facts,
and the accessor in §6.6.5 reports both.

### 6.6.4 UI Adapter Guidelines {#664-ui-adapter-guidelines}

Explorer-style UIs **SHOULD**:

1. Classify by `system.` prefix and separate management modules from user modules.
2. Reflect backend state: if no `system.*` modules are listed, hide management UI; if
   they are listed, show them.
3. Not duplicate authorization: a denied call returns the Core authorization error and
   the UI handles it, rather than pre-filtering with its own policy.

Backend-driven visibility keeps the UI aligned with the actual permission state.

### 6.6.5 Governance State Query {#665-governance-state-query}

Implementations **MUST** expose a public, read-only accessor:

```text
executor.governance_state()      # Python / Rust
executor.governanceState()       # TypeScript
-> GovernanceState              # booleans only; never the ACL/handler itself
```

Field names are normative and identical in language-idiomatic casing. An adapter
written against one SDK reads the same facts from the other two.

#### 6.6.5.1 Fields {#6651-fields}

| Field | Meaning |
|---|---|
| `control_modules_registered` | At least one `system.control.*` module is registered. A registry fact, independent of how registration happened. |
| `read_modules_registered` | At least one read-only `system.*` module is registered. |
| `acl_configured` | An ACL/authorizer is in force for this executor. |
| `builtin_acl_gate_wired` | The running strategy contains the built-in ACL gate, or governed assembly supplies it. |
| `approval_handler_configured` | An approval handler is in force. |
| `builtin_approval_gate_wired` | The running strategy contains the built-in approval gate, or governed assembly supplies it. |
| `policy_strict` | An `ExecutionPolicy` with `strict = true` is in force. |
| `all_control_modules_require_approval` | Every registered `system.control.*` module declares `annotations.requires_approval = true`; `false` when none is registered. |
| `unprotected_control_surface` | Derived flag, defined below. |
| `governed_assembly` | `true` when the executor runs the 0.35 Governed Assembly engine; `false` for legacy pipeline mode. |

`unprotected_control_surface` **MUST** be computed exactly as:

```text
unprotected_control_surface =
      control_modules_registered
   && !(acl_configured && builtin_acl_gate_wired)
   && !(builtin_approval_gate_wired
        && all_control_modules_require_approval
        && (approval_handler_configured || policy_strict))
```

It reports the **absence of a recognised gate**, never the presence of protection. A
wired ACL that permits every call still yields `false`. And `true` does not guarantee
that a call will succeed: a custom step, middleware, or upstream gateway is invisible
by construction.

Read modules are separate for the reason above: folding them into the flag would make
it fire on a deployment with no write surface.

##### 6.6.5.1.1 Why the two gates are not symmetric {#66511-why-the-two-gates-are-not-symmetric}

- `acl_check` is unconditional. When present and an ACL is attached, every call through
  the pipeline is evaluated. "Configured and wired" does mean this gate stands in front
  of `system.control.*`.
- `approval_gate` is per-module conditional. It resolves whether this module needs
  approval and returns immediately when it does not; the handler is never consulted and
  `strict` never fires.

A wired approval gate with a handler therefore gates nothing for a control module that
does not declare `requires_approval`. Kit's control modules all declare it, so the
catalogue is consistent by construction; the accessor still reports the general rule
because internal or manual registration can produce an ungated control module.

`all_control_modules_require_approval` reads the annotation only. A policy-forced
approval is invisible here, failing conservatively: the flag may report `true` where a
policy would in fact gate.

#### 6.6.5.2 Gate detection MUST be by type, not by name {#6652-gate-detection-must-be-by-type-not-by-name}

A custom pipeline step named `acl_check` that never consults an ACL must not satisfy a
name test. The `*_gate_wired` fields **MUST** be determined by the step's type or an
explicit capability marker, matching how the executor wires a gate. Otherwise a
look-alike step produces `builtin_acl_gate_wired = true`, hence
`unprotected_control_surface = false` — the accessor reporting a gate that is not
there.

This is why the accessor belongs on the executor, where step objects are reachable, and
**MUST NOT** be derived by adapters from `describe_pipeline()` or `list_strategies()`
output. Extending `StrategyInfo` with a capability marker is a conforming alternative,
but it is a public API change.

#### 6.6.5.3 Constraints {#6653-constraints}

1. **Pure read.** The accessor **MUST NOT** enforce, warn, throw, or mutate state.
   Reacting to an unprotected surface is the caller's decision.
2. **Booleans only.** The result **MUST NOT** contain the ACL, handler, policy, or rule
   content. SDKs that already expose those may keep doing so; this answers a different
   question.
3. **No default changes.** The two invariants of §6.6.3.1 stand.
4. **Live, not cached.** Swapping the strategy, attaching a provider, or registering a
   control module after a previous call **MUST** be visible in the next call.

#### 6.6.5.4 Conformance {#6654-conformance}

Pinned by Core's `conformance/fixtures/governance_state.json` and
`gate_provider_binding.json`. Coverage **MUST** include at minimum:

- no system modules;
- read modules only;
- control modules with an ACL but no wired ACL gate (legacy presets);
- control modules with an ACL and the built-in gate;
- control modules with a handler but no built-in approval gate;
- control modules that do **not** declare `requires_approval`, gate wired, handler
  attached — `unprotected_control_surface` MUST be `true`;
- the same with `policy_strict = true` — MUST also be `true`;
- all control modules declaring `requires_approval`, gate wired, handler attached —
  MUST be `false`;
- some but not all declaring it — MUST be `true`;
- `policy_strict` with no handler;
- none of the three;
- a custom step named `acl_check` that is not the built-in gate —
  `builtin_acl_gate_wired` MUST be `false`.

#### 6.6.5.5 Providers reach the gate they configure {#6655-providers-reach-the-gate-they-configure}

A provider (ACL/authorizer, approval handler, policy) and the built-in gate that
consumes it **MUST NOT** drift apart (D-129):

1. **Binding.** A provider given to an executor **MUST** be bound into the
   corresponding built-in gate of the running strategy, located by type. This holds
   however the strategy arrived. A provider replaces the one the gate held; an executor
   given none leaves the gate's provider unchanged.
2. **Strategy replacement.** Binding is repeated when the running strategy is replaced.
3. **Reporting.** `governance_state()` reports what the running gate holds, not merely
   what the executor was given. A provider no running gate enforces is reported as
   configured but not wired.

In governed assembly, the engine's authorization and approval phases are the gates, so
these fields report `true` and the configured providers are always consulted.

## 6.7 Canonical System Module Catalogue {#67-canonical-system-module-catalogue}

Kit registers the following modules. The `sys-*.schema.json` files in Kit's `schemas/`
directory define their input and output shapes.

| Canonical ID | Access | Behavior |
| --- | --- | --- |
| `system.health.summary` | Read | Aggregate health counts and per-module entries |
| `system.health.module` | Read | Health, latency and errors for one module |
| `system.manifest.module` | Read | Descriptor and schemas for one visible module |
| `system.manifest.full` | Read | Manifest of modules visible to the caller |
| `system.manifest.search` | Read | Paged search over modules visible to the caller |
| `system.usage.summary` | Read | Usage totals and per-module statistics |
| `system.usage.module` | Read | Usage, callers and hourly buckets for one module |
| `system.control.update_config` | Write | Update a named runtime configuration key in memory |
| `system.control.reload_module` | Write | Request a reload through the host's configured reloader |
| `system.control.toggle_feature` | Write | Toggle a registered module in memory |

All three control modules declare `requires_approval = true`.

### Registration and controls {#registration-and-controls}

- Hosts MUST register reserved `system.*` IDs through Core's privileged registry registration API. Read modules MUST be safe to repeat and MUST NOT mutate registry or configuration state.
- Controls declare `requires_approval`. Governed execution applies Core authorization, approval and audit. Hosts can attach Kit's operational audit and event callbacks through the host assembly.
- Reload MUST accept exactly one of `module_id` and `path_filter`. The latter matches registered module IDs using the [Core path-pattern algorithm A25](https://apcore.apstack.org/spec/algorithms/#a25-match_glob-portable-glob-matching). Managed reload and cancellation are supplied by the host's reloader.
- Configuration updates MUST redact configured sensitive keys in both the old and new values returned to callers and in operational audit records. Configuration updates and toggles MUST leave files on disk unchanged. Hosts that require durable settings manage persistence separately.

See the [Kit architecture specification](0.3-layer-architecture.md#44-ops-control-plane-and-observability-export-layer) for layer ownership and the [migration guide](../migration/core-0.35-kit-0.3.md#replacing-core-system-module-facade) for host assembly and façade replacements.

## Health module output contract {#health-module-output-contract}

`system.health.module` accepts only a nonempty `module_id`. The CLI MUST apply `health <id> --errors N` to the optional `recent_errors` array when rendering the result. The default limit is 10. A limit of zero shows no entries. The CLI MUST NOT send `error_limit` to the executor or change the reported error count.

`system.health.module` MUST emit `module_id`, `status`, `total_calls`, `error_count` and `error_rate` according to `sys-health-module.schema.json`. A module without recorded calls MUST report `unknown` and a zero error rate. Otherwise the rate is the error count divided by the total call count. A rate of at least 0.10 MUST produce `error`. Below that boundary, a positive rate at or above the healthy threshold MUST produce `degraded`. All other observed modules report `healthy`. Enablement MUST remain independent of the measured health status.

The metrics collector MUST count each call with status `error` exactly once, including calls recorded without an error code. The standard outcome observer classifies an outcome as a failed call when the module outcome differs from `ok` or an error code is present. Recording an error event separately increments the Prometheus error counter and MUST NOT change the number of failed calls.

`system.health.summary` MUST conform to `sys-health-summary.schema.json`. It returns `project` with the name and nullable version, `summary` with the total and four status counts, and `modules` ordered by ID. Summary entries contain `module_id`, `status` and `error_rate`. The `error_rate_threshold` option overrides the default 0.01 for the summary only. It MUST NOT move the fixed error boundary. Setting `include_healthy` to false MUST hide only healthy rows and MUST preserve aggregate counts. The shared examples are in `conformance/ops/health_contract.json`.

### Migrating health consumers {#migrating-health-consumers}

Kit 0.4.0 changes the Health wire shape used by 0.3.x. Upgrade readers first. During a rolling upgrade, readers can detect a corrected summary by the presence of a nested `summary` object. Use the same feature check when rolling back a producer.

| Earlier response | Corrected response or host action |
| --- | --- |
| `project_name` | Read `project.name`. Treat a null `project.version` as unspecified. |
| Flat `total_modules`, `healthy`, `degraded`, `error` | Read the counts under `summary`. Include `summary.unknown` for modules with no calls. |
| `overall_status` | Derive a display value from the aggregate counts. A dashboard can prioritize errors, then degraded modules, then healthy modules, and show unknown when no calls were measured. |
| `disabled` or a disabled count | Inspect the host's `ToggleState` separately. Health status alone cannot determine whether dispatch is enabled. |
| Full details in each summary row | Request `system.health.module` for the specific ID to read call totals and latency. |
| `error_calls` in module detail | Read `error_count`. When reporting calls manually, set status to `error` for each failed call. |

## Usage module output contract {#usage-module-output-contract}

### Period filtering {#period-filtering}

Both usage modules accept a `period` with a default of `24h`. The schema MUST enforce `^[1-9][0-9]*[hd]$`. Invalid values, including `0h` and `24H`, are rejected with `SCHEMA_VALIDATION_ERROR`.

All reported totals, per-module statistics, caller counts and detailed latency statistics MUST use the UTC interval from `now − period` through `now`. Trend calculation also uses the immediately preceding interval of the same length.

### Hourly distribution {#hourly-distribution}

`system.usage.module` MUST emit exactly 24 UTC buckets ending at the current hour, in ascending order, using the key format `YYYY-MM-DDTHH`. Empty buckets MUST have zero calls and zero errors. The period filters counts within the buckets, while the number and order of buckets stay fixed.

### p99 latency {#p99-latency}

`system.usage.module.p99_latency_ms` MUST use nearest rank. Sort the samples in ascending order, compute the one-based rank as `ceil(0.99 × N)`, and return the sample at that rank. An empty sample set yields `0`. For samples from 1 through 100, the result is `99`.

### Caller attribution {#caller-attribution}

Usage entries for a call without a caller ID MUST use the literal `unknown` for `caller_id`.

### Trend {#trend}

Evaluate the following rows in order using the current and previous call counts.

| Condition | Trend |
| --- | --- |
| Both counts are zero | `stable` |
| Current count is zero | `inactive` |
| Previous count is zero | `new` |
| Current divided by previous exceeds 1.2 | `rising` |
| Current divided by previous is below 0.8 | `declining` |
| All remaining cases | `stable` |

### Schemas and conformance {#usage-conformance}

Each SDK MUST expose the complete output schema for both usage modules. Reported results MUST validate against Kit's `sys-usage-summary.schema.json` and `sys-usage-module.schema.json`. The shared `conformance/ops/usage_contract.json` cases drive the actual modules through the executor and verify the values, including period filtering, p99 and bucket formatting. The shared `conformance/ops/system_modules_hardening.json` cases cover operational invariants.
