# ACL rule engine

`apcore-kit/config` provides the YAML ACL loader, ordered rule engine, validation, and the `ACLAuthorizer` adapter for Core. Use the adapter to integrate ACL decisions into the [Core governed pipeline](https://apcore.apstack.org/spec/0.35-core-contracts/#2-p0-1-two-phase-authorization-pep-pipeline-and-final-snapshot-approval-binding). The [migration guide](../migration/core-0.35-kit-0.3.md#migrating-the-acl-rule-engine) shows the SDK entry points.

The numbered sections describe Kit's ACL contract. References to execution, delegation, or approval sections outside this page refer to the [Core protocol specification](https://apcore.apstack.org/spec/protocol-spec/). Kit's ACL audit records describe policy evaluation. Core's `AuditSink` records governed execution intent and outcome and applies Core's dispatch policy.

Capability discovery uses the same ordered caller and target matching as invocation. It evaluates built-in conditions that can be decided from context and can return a `conditional` hint for a reachable argument-dependent allow rule. Discovery MUST NOT invoke custom condition handlers or deliver ACL decision audit records. The executor evaluates the complete policy when a caller invokes the module.

### 6.1 ACL Files

```yaml
# acl/global_acl.yaml

$schema: "https://apcore.dev/acl/v1"
version: "1.0.0"

# Global rules (evaluated in order, first-match-wins)
rules:
  # Rule 1: System internal modules unrestricted
  - callers: ["@system"]
    targets: ["*"]
    effect: allow
    description: "System calls are always allowed"

  # Rule 2: API layer can only call orchestration layer
  - callers: ["api.*"]
    targets: ["orchestrator.*"]
    effect: allow
    description: "API layer calls orchestration layer"

  # Rule 3: Orchestration layer can call executor layer
  - callers: ["orchestrator.*"]
    targets: ["executor.*"]
    effect: allow
    description: "Orchestration layer calls executor layer"

  # Rule 4: Forbid executor layer calling API layer
  - callers: ["executor.*"]
    targets: ["api.*"]
    effect: deny
    description: "Block reverse calls from executor to API"

  # Rule 5: Everyone can call common modules
  - callers: ["*"]
    targets: ["common.*"]
    effect: allow
    description: "Common modules accessible to all"

  # Rule 6: Conditional access to payment modules
  - callers: ["api.*"]
    targets: ["executor.payment.*"]
    effect: allow
    description: "Payment access restricted to admin/finance"
    conditions:
      identity_types: ["user"]
      roles: ["admin", "finance"]
      max_call_depth: 5

# Default policy
default_effect: deny

# Audit configuration
audit:
  enabled: true
  log_level: info
  include_denied: true
```

**ACL Rule Fields:**

| Field | Required | Type | Description |
|-------|----------|------|-------------|
| `callers` | **MUST** | `list[string]` | Caller patterns, at least one (OR logic: any match is sufficient). Arity is closed — §6.2.1. |
| `targets` | **MUST** | `list[string]` | Target patterns, at least one (OR logic: any match is sufficient). Arity is closed — §6.2.1. |
| `effect` | **MUST** | `"allow" \| "deny"` | Access decision |
| `approval` | **MAY** | `"required" \| "not_required"` | Whether a call this rule allows must be put to a human; absent means `not_required` (§6.1.6) |
| `description` | **SHOULD** | `string` | Human-readable rule description |
| `conditions` | **MAY** | `object` | Additional conditions (all must pass, AND logic) |

**Conditions sub-fields:**

| Field | Type | Description |
|-------|------|-------------|
| `identity_types` | `list[string]` | The current actor type must be in the list |
| `roles` | `list[string]` | At least one current actor role must overlap |
| `scopes` | Nonempty `list[string]` | The current actor must have every listed effective scope (§6.11) |
| `subject_types` | Nonempty `list[string]` | The root subject type must be in the list (§6.11) |
| `subject_roles` | Nonempty `list[string]` | At least one root subject role must overlap (§6.11) |
| `max_delegation_depth` | `integer` (0–8) | The number of active delegation links must not exceed the threshold (§6.11) |
| `max_call_depth` | `integer` | Call chain length must not exceed threshold |
| `arguments` | `object` | Predicates over the call's argument **keys** (§6.1.7) |
| `$or` | `list[object]` | Compound: passes if **any** sub-condition object passes (each sub-object's keys are AND-ed internally). Sub-objects **MAY** contain further compound operators. |
| `$not` | `object` | Compound: passes if the wrapped condition object **fails**. An empty object **MUST** evaluate to false (fail-closed). |

**Compound operators and async sub-conditions.** Implementations **MUST** evaluate `$or` / `$not` sub-conditions using the same evaluator mode (sync or async) as the enclosing call. An async-only sub-condition under a sync evaluator **MUST** be treated as **unevaluable** per §6.1.1 — *not* as unsatisfied — and **SHOULD** emit a warning. Handlers **SHOULD** therefore be registered for both sync and async paths.

The table above lists the conditions every implementation provides. It is **not** a closed set: implementations **MUST** expose a registration API (`register_condition` / `registerCondition` and their async counterparts) so a deployment can add its own condition keys. A key outside the table is therefore not invalid by construction — it is valid exactly when a handler has been registered for it, which is a runtime property, not a document property.

#### 6.1.1 Unevaluable conditions {#611-unevaluable-conditions-v1220-100}

A condition that **is false** and a condition that **cannot be evaluated** are different outcomes and **MUST NOT** be represented the same way.

- A condition **is false** when a registered handler ran to completion and returned false, having understood the value it was given. This is an ordinary non-match: the rule does not apply to this call, and evaluation continues with the next rule.
- A condition is **unevaluable** when the implementation cannot obtain an answer to the condition **as written**.

"Unevaluable" is a **principle, not a closed list**. The situations below are the ones every implementation meets; an implementation that encounters another **MUST** classify it by the principle, and **MUST NOT** default it to UNSATISFIED because it is unlisted:

1. the condition key has **no registered handler** resolvable on the evaluation path in use (§6.1.3);
2. the handler **raised, threw, or panicked**;
3. the handler was **asynchronous and could not be resolved** on the synchronous `check()` path (§6.1.3);
4. the condition's **value is malformed for its key** — `$or` whose value is not a list, an **element of `$or` that is not a condition object**, `$not` whose value is not an object, or any value a handler cannot interpret as an instance of what that key means;
5. **`conditions` itself is not a mapping.**

!!! danger "Why 4 and 5 are unevaluable and not merely false"
    A handler handed `$or: "not-a-list"` can return false, run to completion, and look
    from the outside exactly like a handler that answered "no". It has not answered
    the author's question — there is no question to answer, because the rule is
    malformed. Recording that as UNSATISFIED would leave a `deny` rule carrying
    `$or: "typo"` silently inert. The same holds for a `conditions` value that is not a
    mapping, which a YAML load rejects but direct construction and runtime rule
    insertion do not.

Treating an unevaluable condition as a plain non-match is unsafe, and unsafe asymmetrically. A rule's `effect` decides which direction "does not match" points:

| Rule `effect` | Condition is false | Condition is unevaluable |
|---|---|---|
| `allow` | rule does not match → continue | rule does not match → continue (**MUST NOT** grant); a carried `approval: required` becomes **pending** (rule 5) |
| `deny` | rule does not match → continue | rule **MUST** take effect → the call is **denied** |

Stated normatively:

1. When a rule's conditions are unevaluable, the implementation **MUST** resolve the rule toward refusing access: a `deny` rule **MUST** match and deny; an `allow` rule **MUST NOT** match and **MUST NOT** grant.
2. The implementation **MUST** record the failure in the audit entry: `handler_error` (§6.3.1) **MUST** be non-null and **MUST** name the offending condition's **path** (§6.1.4) and the reason. When more than one condition in a single `check()` is unevaluable, `handler_error` **MUST** report every one it determined, ordered **lexicographically by condition path** and separated by `"; "`. Ordering by path rather than by evaluation order is required because the two are not the same across languages — `serde_json`'s map is ordered while Python `dict` and JavaScript objects preserve insertion order — and by path rather than by key because a key may occur more than once at different points in a nested `$or` / `$not` tree, which leaves ordering by key undefined. Which failures are guaranteed to be *determined* is §6.1.4's subject.
3. The implementation **MUST** emit a warning naming the condition path, the rule's index, and the rule's `effect`. The `effect` is required in the message because a misconfigured `deny` rule is the consequential case.
4. An unevaluable condition **MUST NOT** raise out of `check()`. §6.3's return contract holds: `check()` returns a boolean.
5. **An unevaluable `allow` rule's approval requirement is pending, not discarded.** Rule 1's "MUST NOT grant" means the rule steps aside from the authorization decision. A rule carries a second, independent axis — its approval requirement (§6.1.6) — and that axis **MUST NOT** be lost when the first resolves to unevaluable:

    - **Record and continue.** When an `allow` rule carrying `approval: required` is unevaluable, the implementation **MUST** record a **pending approval requirement** and continue scanning. The rule itself still **MUST NOT** grant, per rule 1.
    - **Compose on grant.** When authorization is subsequently granted — by a later `allow` rule **or** by `default_effect: allow` — the reported requirement **MUST** be the disjunction of the pending requirement and the granting rule's own. `matched_rule_index` names the rule that decided **access**, which is the granting rule and not the unevaluable one that raised the requirement: the same call therefore reports a different index depending on whether the projection was available, and that is correct rather than an inconsistency to reconcile. A pending requirement carried through `default_effect` yields `approval_required: true` with `matched_rule_index: null`, which is a legal combination.
    - **A denial clears it.** When the final decision is `deny`, the approval requirement **MUST** be reported as `false`, and `matched_rule_index` **MUST** continue to name the rule that actually decided rather than the unevaluable one. "Denied **and** put it to a human" is the same meaningless state §6.1.6 rule 2 rejects on a single rule, and it is no more meaningful assembled from two.
    - **Scope is required, and the existing classification already supplies it.** A rule whose `callers` / `targets` patterns do not match this call raises no pending requirement: a rule written about one caller **MUST NOT** attach a human to calls it was never written about. This needs no pattern test at the point the requirement is raised, and an implementation **MUST NOT** add one — §6.1.4 rule 4 already resolves a well-formed non-matching rule to UNSATISFIED without consulting its conditions, so it never reaches this rule at all, while §6.1.4.1 resolves a malformed-pattern rule to UNEVALUABLE *before* any pattern is read, so it does. Re-reading a malformed pattern field here is precisely the fail-open §6.1.4.1 exists to prevent.
    - **Unknowable scope counts as scope.** A rule that is unevaluable because its own `callers` / `targets` field is **malformed** (§6.1.4.1) **MUST** raise the pending requirement. Its scope cannot be read, so it cannot be shown not to apply here. This is the one point at which a requirement attaches without a demonstrated pattern match, and it is consistent in severity with what the same malformed rule already does under `deny`, where an unreadable scope denies every call.

    A pending requirement does not alter the audit record of the failure: `handler_error` still records the unevaluable condition per rule 2, and a pending requirement neither suppresses nor substitutes for it. Rule 3's warning **MUST** additionally name the requirement as pending when one is raised. A warning that says only "the `allow` rule does not match and MUST NOT grant" reads as "this rule had no further effect", which is wrong on a call that a later rule then grants with the requirement attached.

!!! danger "Why the requirement outlives the rule that carried it"
    The shape §6.1.7 is written for is a narrow approval rule ahead of a broad allow —
    `git push --force` needs a human, `git push` does not. If an unevaluable narrow rule
    merely stepped aside, the broad rule would grant with no requirement of its own:
    `allow` with `approval_required: false` on exactly the call the operator gated, and a
    `matched_rule_index` pointing at a rule that never mentioned approval.
    `default_effect: allow` would reach the same end with no second rule at all. §6.9
    rule 4 applies the same principle one layer out: a policy may **add** a requirement
    and **MUST NOT** remove one the ACL set.

    Requiring a human, rather than denying outright, is the right resolution: the
    condition that could not be evaluated is the one that decides whether *this* call is
    the dangerous one, so refusing would turn every ordinary `git push` into a hard
    failure — the over-refusal §6.1.7 exists to eliminate.

**Propagation through AND and the compound operators.** A `conditions` object combines its keys with AND, and `$or` / `$not` nest further objects, so the three outcomes need composition rules. They are three-valued (Kleene) logic, and they are normative — without them the same rule set resolves differently in different implementations:

| Combination | Result |
|---|---|
| AND (a `conditions` object's keys) — any child UNSATISFIED | UNSATISFIED (an outright "no" wins, even if a sibling was unevaluable) |
| AND — no child UNSATISFIED, at least one UNEVALUABLE | UNEVALUABLE |
| AND — every child SATISFIED | SATISFIED |
| `$or` — any child SATISFIED | SATISFIED (an outright "yes" wins, even if a sibling was unevaluable) |
| `$or` — no child SATISFIED, at least one UNEVALUABLE | UNEVALUABLE |
| `$or` — every child UNSATISFIED | UNSATISFIED |
| `$not` — child SATISFIED | UNSATISFIED |
| `$not` — child UNSATISFIED | SATISFIED |
| `$not` — child UNEVALUABLE | **UNEVALUABLE** |

`$not` of an unevaluable condition **MUST NOT** yield SATISFIED. Negating "no answer" into "yes" would let a misspelled key inside a `$not` satisfy the very rule it was meant to gate — the bypass this section exists to close, reintroduced one nesting level down.

An implementation **MAY** short-circuit AND on the first UNSATISFIED child and `$or` on the first SATISFIED child, and is then not required to evaluate the remaining children. It **MUST NOT** short-circuit on UNEVALUABLE: the remaining children may still produce the decisive outcome.

Short-circuiting applies to **handler execution only**, never to the precheck: §6.1.4 requires the whole `conditions` tree to be examined for structural and registry faults before any handler runs, so a misspelled key or a malformed operator is found and recorded whether or not a sibling would have short-circuited past it.

What remains order-dependent is narrow and stated deliberately. `{"roles": ["admin"], "flaky": true}`, where `flaky` is registered but its handler throws, evaluated for a caller with no `admin` role: the precheck passes both keys, and an implementation that reaches `roles` first short-circuits AND on UNSATISFIED and never runs `flaky`. It therefore reports no `handler_error`, while an implementation that reaches `flaky` first reports one. Both are conformant — the **decision** is identical, and only an execution-origin diagnostic differs. An implementation that prefers fully deterministic diagnostics **MAY** evaluate every child; §6.1.4's guarantee covers configuration faults either way.

!!! danger "Why an unevaluable condition cannot simply be a non-match"
    If an unevaluable condition only made the rule not match, `deny` rules would be the
    ones that fail open: a single misspelled key — `role:` for `roles:` — would turn a rule
    its author believed was blocking into decoration, and the call would fall through to
    the next rule or to `default_effect`. §7.9.4(4) requires that a typo cannot silently
    disable an execution policy; this section extends the same guarantee to ACL rules.

#### 6.1.2 Load-time validation of condition keys {#612-load-time-validation-of-condition-keys-v1220-100}

Condition handlers are registered at **runtime** into a process-wide registry, and an ACL can legitimately be loaded before a deployment registers its custom handlers — configuration-driven discovery (`acl.root`, §9.1.1) commonly runs during framework bootstrap, ahead of application code. Load-time validation therefore **MUST NOT** be fatal:

1. Loading or constructing an ACL **MUST NOT** fail because a rule references a condition key that has no registered handler at that moment.
2. Loading or constructing an ACL **MUST** emit a warning for each such key, naming the rule index, the key, and the rule's `effect`.
3. Implementations **MUST** provide an explicit validation entry point — named `validate_rules` (`validateRules`), **not** `validate_conditions`, because it reports structural faults in `callers` and `targets` as well (§6.1.4.1), returning findings of a type named `RuleValidationFinding` in every SDK — that reports every rule failing §6.1.4's precheck, so a deployment can assert on the result once registration is complete. It **MUST NOT** mutate the ACL, and **MUST** report, per finding, at least: rule index, fault **path** (§6.1.4), the offending key where one exists, rule `effect`, and the two resolvability flags of §6.1.3. Findings **MUST** be ordered by rule index, then lexicographically by path — by path and not by key, because a nested `$or` may carry the same key at several positions and ordering by key alone is then undefined.
4. Every ACL entry point that accepts rules is covered — file loading, direct construction, and runtime rule insertion alike. An implementation **MUST NOT** validate only the file-loading path.

#### 6.1.3 Sync and async handler registries {#613-sync-and-async-handler-registries-v1220-100}

"Registered" is not one property. Implementations keep **two** condition-handler registries, and `async_check()` consults the async registry first and then falls back to the sync one, while `check()` consults only the sync registry. The asymmetry is therefore one-directional:

| Registered as | `check()` (sync) | `async_check()` |
|---|---|---|
| sync only — the built-in `identity_types`, `roles`, `max_call_depth`, `arguments` | resolves | resolves (falls back) |
| both — the built-in `$or`, `$not` | resolves | resolves |
| **async only** | **does not resolve → UNEVALUABLE (§6.1.1)** | resolves |
| neither | UNEVALUABLE | UNEVALUABLE |

An async-only key is thus a live rule on one path and an unevaluable condition on the other. Four consequences are normative:

1. §6.1.2's validator **MUST** report `sync_resolvable` and `async_resolvable` as separate flags per finding, and **MUST NOT** collapse them into a single boolean. Without this, the same ACL validates differently depending on which registry an implementation consults, and an operator cannot tell an unregistered key from a key that is merely unusable on the path their application calls.
2. Both flags mean **resolvable on that evaluation path**, not "present in that registry". `async_resolvable` is therefore the union of the two registries, because `async_check()` falls back to the sync one — a key registered only synchronously is `async_resolvable`. They are named `*_resolvable` rather than `*_registered` for exactly this reason: `async_registered` would read as a lookup in the async registry and be false for every built-in leaf handler, which resolves on both paths.
3. For a fault that has **no condition key** — a malformed pattern field, a non-mapping `conditions`, a malformed `$or` **element** — both flags **MUST** be `false` and the finding's key field **MUST** be null. A malformed operator **value** is the other case and is *not* keyless: `$or: "nope"` is a fault attached to the `$or` key, so the finding **MUST** carry `$or` as its key, at path `$or`, with both flags still `false`. The flags describe the fault, not the key's registration — `$or` is always registered, and reporting it resolvable would say the malformed rule is fine. The flags answer "can this fault be resolved by evaluating on that path", and a structural fault resolves on neither. They **MUST NOT** be read as "is the key registered", which would report a malformed `$or` value as resolvable on both paths because `$or` itself has a handler.
4. A finding **MUST** be emitted whenever `sync_resolvable` is false, including when `async_resolvable` is true — an application calling `check()` has a condition it cannot evaluate. A caller that only ever uses `async_check()` may choose to ignore such a finding; that choice belongs to the caller, not to the validator.

A key that resolves on both paths is not a finding.

This is diagnostics, not enforcement. The guarantee that a broken `deny` rule cannot silently pass traffic is §6.1.1's, and holds whether or not anyone calls the validator.

**The executor's ACL step MUST take the async path (D-105).** An implementation whose ACL exposes an async evaluation entry point **MUST** use it from the executor's ACL step (`acl_check`), falling back to the synchronous one only when no async entry point exists. On the sync path a condition registered through `register_async_condition` is *async only* — the third row of the table above — and resolves to UNEVALUABLE, so an `allow` rule carrying it would stop granting and a `deny` rule carrying it would deny unconditionally rather than when the handler says so. Both directions are wrong, and the async condition registry would be unreachable from the only path that enforces.

#### 6.1.4 Structural and registry precheck {#614-structural-and-registry-precheck-v1250-100}

Two requirements pull against each other unless the work is split. §6.1.1 rule 2 wants `handler_error` to be deterministic across implementations; the composition rules permit short-circuiting, which makes *evaluation order* — and therefore which failures are even reached — implementation-defined. And §6.5 keeps "conditions present, no context supplied" a non-match, which would let a misspelled key on a context-less call escape §6.1.1 entirely.

Both are resolved by separating what can be decided **without a context and without running anything** from what cannot.

**The precheck.** Before evaluating a rule, an implementation **MUST** examine that rule's structure — including its entire `conditions` tree, every branch nested inside `$or` and `$not` — and determine:

- whether `callers` and `targets` are each a **list of strings** (§6.1.4.1);
- whether `conditions` is a mapping (§6.1.1 case 5);
- for each condition key, whether a handler is resolvable on the evaluation path in use (§6.1.1 case 1, §6.1.3);
- for each compound operator, whether its value has the required shape (§6.1.1 case 4).

The precheck is **context-independent** and **MUST NOT** invoke any handler. It examines structure and the registries only.

**Ordering, normatively:**

1. The precheck **MUST** run before §6.5's "conditions present but no context provided" check. A rule that fails the precheck is unevaluable **whether or not** the call supplied a context: a misspelled key is misconfigured regardless of who is calling. Otherwise `conditions: {mispelled: true}` on a `deny` rule would pass traffic whenever the caller carried no identity.
2. A rule that **passes** the precheck and then finds no context still takes §6.5's path and does not match. A registered, context-dependent condition — `roles`, `identity_types`, `max_call_depth` — **MUST NOT** be treated as unevaluable merely because this call carried no context. It is answerable in principle; this caller just did not supply the input. §6.5 governs this case.
3. The precheck **MUST NOT** short-circuit. It has no decisive outcome to short-circuit on, and its completeness is what makes §6.1.1 rule 2 achievable.
4. **The precheck decides whether a rule can be evaluated; it MUST NOT enlarge the set of calls a rule applies to.** A rule that a *well-formed* pattern field definitively excludes from this call does not participate in the decision, and its faults elsewhere **MUST NOT** affect it. In order:

    a. Precheck the **structure** of `callers` and `targets` (§6.1.4.1).
    b. If a pattern field is **malformed**, the rule's scope is unknowable, so the rule **MUST** be unevaluable and resolve per §6.1.1's effect table.
    c. If both pattern fields are well-formed and either fails to match, the rule **does not apply to this call**. Evaluation continues with the next rule, and any fault in the rule's `conditions` **MUST NOT** be consulted, reported in `handler_error`, or allowed to change this call's decision.
    d. Only a rule whose patterns matched reaches the `conditions` precheck.

5. **A precheck fault gates the rule; it does not enter the composition table.** §6.1.1's table says an outright "yes" wins an `$or` even when a sibling is unevaluable. That governs conditions the implementation actually **evaluated**. A fault the precheck found is different in kind: the rule is not well-formed enough to evaluate, so it is UNEVALUABLE as a whole and no sibling can rescue it.

    `{"$or": [{"mispelled": true}, {"roles": ["dev"]}]}` for a caller who **has** `dev` is the discriminating case: the composition table alone would make the `$or` SATISFIED, and gating makes the rule unevaluable. Gating is what the principle demands — otherwise a typo is silent for exactly as long as some sibling keeps matching. Gating is also **required** for consistency with rule 1: a precheck fault must resolve a context-less call, where no condition is ever evaluated and the table has nothing to operate on.

    The split is precheck versus execution, not structural versus everything. A **registered** handler that throws is execution-origin, so the table does apply: `{"$or": [{throwing_key: true}, {"roles": ["dev"]}]}` for a `dev` caller is SATISFIED, and an `allow` rule carrying it grants. Both directions are pinned by `conformance/config/acl_handler_error.json`.

    Without (c), one misspelled key in a narrowly scoped rule would decide calls that rule was never written about: `callers: ["api.*"]` with `conditions: {mispelled: true}` and `effect: deny` would deny a `worker.*` caller, which breaks first-match-wins. The fault is still real — `validate_rules()` (§6.1.2) reports every fault in every rule regardless of any call, and that is where a scoped rule's typo is meant to surface.

**Determinism.** Because the precheck is context-independent, handler-free and exhaustive, its findings are a pure function of the rule. Every conforming implementation **MUST** therefore produce the **same set** of precheck-origin `handler_error` entries for the same rule, in the same order (§6.1.1 rule 2's path ordering). Diagnostics that originate in handler *execution* — a registered handler that throws, an async handler unresolvable on the sync path — carry no such guarantee, because execution may short-circuit.

**Condition paths.** A finding names the position of the offending condition in the tree, not merely its key, because a key may appear at several positions:

| Position | Path |
|---|---|
| a key `k` at the root of `conditions` | `k` |
| a key `k` inside the *i*-th element of `$or` (0-based) | `$or[i].k` |
| a key `k` inside `$not` | `$not.k` |
| the `conditions` object itself | `$` |
| the rule's `callers` / `targets` (§6.1.4.1) | `callers` / `targets` |
| an `$or` element that is not a condition object | `$or[i]` |

Paths nest, so a key inside `$not` inside the second `$or` branch is `$or[1].$not.k`. A fault that is not attached to a key — a malformed `$or` element, a non-mapping `conditions`, a malformed pattern field — is reported at the position of the malformed value itself and **MUST NOT** be skipped: skipping is how a whole `$or` branch disappears without anyone being told. Implementations **MUST** use this form; it is what `handler_error` orders by and what §6.1.2's validator reports.

##### 6.1.4.1 Malformed `callers` / `targets` {#6141-malformed-callers-targets-v1250-106}

`callers` and `targets` are **lists of patterns**, and both the element type and the **arity** are constrained (§6.2.1). A value that is not a list of strings, or a list whose shape is outside §6.2.1's closure, is a malformed rule, and the precheck **MUST** classify it as unevaluable — resolving per §6.1.1's effect table, so an `allow` rule does not grant and a `deny` rule takes effect. It **MUST NOT** raise out of `check()`, and it **MUST NOT** be treated as a pattern set.

Rationale: the failure is a fail-**open**. A bare string is iterable in several host languages, so `callers: "admin.*"` written where `callers: ["admin.*"]` was meant would iterate the string **character by character**; the `*` character is a valid pattern that matches everything, so an `allow` rule carrying that typo would grant access to **every caller**.

`ACL.load` rejects a non-list `callers` / `targets`, so a YAML file cannot reach the type fault; direct construction and runtime rule insertion can, which is the same route §6.1.1 case 5 exists for. An implementation whose type system makes the value unrepresentable (for example a `Vec<String>` field) satisfies this half by construction and needs no runtime check.

The **shape** half is different: no type system exempts an implementation from it, because a list type constrains the element type but not length or element content. §6.2.1 closes every entry point against a malformed shape, so what remains for this precheck is a value assigned onto a rule *after* it has already been accepted by an entry point — installed inside a live `ACL` (via `load`, direct construction, or `add_rule`) and mutated afterward through an accessor the caller already holds a reference to. That is the one route no entry point runs again to intercept. A rule mutated *before* it is ever offered to an entry point — including a rule handed to `ACL`'s own constructor as part of a list of already-built rule objects — is still being offered to an entry point for the first time, and **MUST** be rejected there like any other malformed rule reaching that entry point (§6.1.6 rule 3); construction cannot exempt a rule from the check every other rule in the same list gets merely because the rule object predates the `ACL` it is being handed to.

**Special patterns:**

| Pattern | Description |
|---------|-------------|
| `@external` | Matches calls with no caller_id (external entry points) |
| `@system` | Matches calls where identity type is `system` |
| `*` | Wildcard, matches all module IDs |

#### 6.1.5 The rule key set is closed {#615-the-rule-key-set-is-closed-v1270-107}

`callers`, `targets`, `effect`, `approval`, `description` and `conditions` are the **complete** set of keys an ACL rule may carry (`approval` is defined in §6.1.6). Loading a rule with any other key **MUST** fail with `ACLRuleError`, naming the rule index and the offending key.

This is the same principle §6.1.2 applies to condition keys, in the other half of the rule, and it can be stricter: an unknown **condition** key cannot fail the load, because `register_condition` writes to a runtime registry that discovery may legitimately precede. A rule **key** has no such excuse — the set is fixed by this section and by `schemas/acl-config.schema.json`, which declares `additionalProperties: false` on a rule.

!!! danger "A dropped key widens an `allow` rule, silently"
    If an unrecognised key were discarded, the rule would apply unnarrowed. On a `deny`
    rule that is over-broad and therefore safe. On an `allow` rule it is a **privilege
    escalation**: an operator who writes a key intending to restrict a rule gets a rule
    with no restriction and no warning. This is the §6.1.1 defect class — a silent
    fail-open produced by a key nothing evaluates — on the pattern side rather than the
    condition side.

**The `effect` value set is closed too, at every entry point.** `effect` accepts `"allow"` and `"deny"` and nothing else — §6.1's field table says **MUST** and `schemas/acl-config.schema.json` declares the enum. A rule carrying any other value **MUST** be rejected with `ACLRuleError` naming the offending value, and the rule index wherever the entry point has one — a rule under construction has no position yet, and an implementation **MUST NOT** invent one; it names the value alone. It **MUST** be rejected at **every** entry point that accepts a rule — file loading, direct construction, and runtime insertion — on §6.1.6 rule 3's reasoning, which applies here unchanged. `default_effect` is closed on the same terms, at every entry point that accepts one; its rejection names the offending value, there being no rule index to name. §6.2.1 closes a pattern array's **shape** on the same terms.

An implementation **MUST NOT** resolve an unrecognised `effect` to a decision, nor pass it through as one. **Closing the entry points is the mechanism**: once every entry point rejects, no evaluation-time branch for an unrecognised value is reachable through any API this specification defines, and the decision read becomes total over the closed set rather than a fallback with a default arm. A value that arrives by some route outside those entry points — assigning the field on an already-constructed rule, which no constructor can intercept — is outside what this section can require: an implementation **MAY** guard it and **MUST NOT** silently normalise it.

Rationale: reading an unrecognised value as `deny` is a fallback that looks safe and is not — under `default_effect: allow` a rule the operator wrote to permit becomes a rule that **denies everything it matches**, with no error and no warning, and the reading is only ever *accidentally* right on a `deny` rule. Passing the value through is worse: `effect: "Allow"` would surface as a verdict string no consumer parses, in `AccessDecision.access` and in the audit entry's `decision`, and the same literal comparison that decides whether the rule carries an approval requirement would silently drop the `approval: required` attached to it.

**Reserved names.** `id`, `actions` and `priority` are reserved for future specification versions and are evaluated by no implementation. They are **rejected at load like any other unknown key**, and an implementation **SHOULD** name them as reserved in the error rather than merely unknown, because an operator who wrote `actions: ["describe"]` intended a restriction and deserves to be told the key does not exist yet rather than that they mistyped something. The schema does not declare them among a rule's properties, so `additionalProperties: false` catches them.

#### 6.1.6 Authorization and approval are two results, not one {#616-authorization-and-approval-are-two-results-not-one-v1280-108}

An ACL rule answers **two** independent questions, and folding them into one enumeration makes a meaningless state representable while forcing a real one to be spelled badly.

- **Authorization** — may this caller reach this target at all? `allow` / `deny`.
- **Approval requirement** — must *this particular call* be put to a human before it runs? `true` / `false`.

"Denied **and** needs approval" is not a state that means anything, and "allowed **but** ask first" is not a third kind of denial. A rule therefore carries `effect` plus an orthogonal optional field:

```yaml
rules:
  - callers: ["*"]
    targets: ["cli.git_push"]
    effect: allow
    approval: required          # required | not_required (default)
    conditions:
      arguments: { has_key: ["force"] }
```

1. `approval` is optional; its absence means `not_required`. **`not_required` is the absence of a requirement, never the suppression of one.** Writing it explicitly on a rule asserts that *this* rule asks for no human; it does not cancel a requirement another rule raised, including a pending one under §6.1.1 rule 5. There is no way to spell "and cancel anything else" on a rule, deliberately — §6.9 rule 4 refuses that power to a module-scoped policy, and a rule further down the same file is not a better place to grant it.
2. `approval: required` on a `deny` rule **MUST** be rejected at load with `ACLRuleError`. The combination has no meaning, and silently ignoring one half of a governance rule is the failure mode §6.1.5 exists to prevent.
3. The combination **MUST** be rejected at **every** entry point that accepts a rule — file loading, direct construction, and runtime insertion. An `add_rule` that returns nothing by its own contract is not exempt: an implementation **MUST** either provide a fallible variant beside it or fail loudly, in whatever way that language already signals an unconstructable value. A `deny` rule never reaches the approval gate, so a requirement attached to one can only ever mislead the operator who wrote it, and accepting it through one entry point while rejecting it at the others is worse than either.
4. The field depends on the closed rule key set (§6.1.5). An implementation that dropped unknown keys would read a `deny`-with-`approval` rule as a bare rule and act on half of what the operator wrote.

Rule-driven approval is one input to Core's merged approval gate. Authorization can require approval for an individual call. Core decides whether execution can proceed under the [governed approval contract](https://apcore.apstack.org/spec/0.35-core-contracts/#25-merged-approval-gate-single-use-credentials-and-mutation-integrity).

#### 6.1.7 The `arguments` condition {#617-the-arguments-condition-v1280-108}

One **built-in** condition key, part of the condition language §6.1 defines rather than beside it:

| Predicate | Passes when |
|---|---|
| `has_key` | **any** of the named keys is present in the call's arguments |
| `has_all_keys` | **every** named key is present |
| `has_none_of` | **none** of the named keys is present |

**No predicate reads a value, and that is a design constraint rather than a first cut.** Three reasons, in order of weight:

1. Argument values may contain secrets. Access rules operate on key presence so argument values stay out of governance decisions and `handler_error` diagnostics. Observability capture applies the configured redaction rules in §10.6.1 when the module has no input schema.
2. Governed execution evaluates argument conditions after schema validation. The rule vocabulary uses key presence consistently across direct ACL calls and governed calls.
3. Key presence answers the driving requirement. "Did this call carry `--force`?" is a presence question.

Value-level predicates (`equals`, `matches`, ordering comparisons) are deliberately **not** specified. If they are added later they **MUST** carry a precondition that the module declares an `input_schema`, or resolve as unevaluable under §6.1.1.

**It is built-in and requires no registration.** `register_condition` writes runtime code into a process-wide registry; a deployment-registered argument handler would be exactly the unauditable host code §7.9.6 rule 2 exists to keep out of a governance verdict. A fixed vocabulary keeps the decision reproducible from the ACL document. This says the condition needs no registration, not that `register_condition` is forbidden from replacing it: that call can already replace `roles`, which is equally consequential, and special-casing one built-in would be arbitrary. A deployment that replaces a built-in condition owns the consequence. Being built-in also means §6.1.4's precheck covers it: `argument:` written for `arguments:` is an unregistered condition key, so the rule is unevaluable rather than silently inert.

#### 6.1.8 The governance projection {#618-the-governance-projection-v1280-108}

The `arguments` condition reads a **governance projection** of the call's arguments, not the arguments themselves and not `redacted_inputs`.

1. In Governed Assembly, `ACLAuthorizer` **MUST** derive the projection from the validated invocation supplied by Core to `post_validation`. Pre-execution evaluation defers conditions that depend on this projection.
2. The projection **MUST** carry the argument **key set**, and **MAY** carry each key's JSON type. It **MUST NOT** carry any argument value. A projection that structurally cannot hold a value cannot leak one, whatever a future predicate does with it.
3. The projection **MUST** be computed by the framework and **MUST NOT** be accepted from caller-supplied input. Where an implementation carries it on a context object that is also deserialized from the wire, the field **MUST** be transient — excluded from serialization and ignored on deserialization. A caller that could supply its own projection could satisfy `has_none_of` for a call whose arguments say otherwise, which turns the condition into a caller-controlled switch.
4. How the projection reaches the condition is **idiomatic** and unconstrained: carrying it on the execution context and passing it as an argument to the check are both conforming, as long as rules 1–3 hold. What is fixed is that the condition sees it and that a caller cannot forge it.
5. Implementations **MUST NOT** substitute `redacted_inputs`. It carries the observability values captured under §10.6.1. Rule 2 defines the input to a governance decision.

**Well-formedness and availability.** Four cases, all resolving to UNEVALUABLE under §6.1.1's principle rather than to a boolean. The direction matters: every one of them is a shape where "false" would be safe on a `deny` rule and **fail open on an `allow` rule**, which is the defect class §6.1.1 exists to close.

1. **No projection available.** `check()` is public API and a caller that is not the Executor may invoke it without one. The condition is UNEVALUABLE. It **MUST NOT** be evaluated against an empty stand-in: `has_none_of` over an empty key set is *satisfied*, so an `allow` rule would grant for a call whose arguments were never seen.
2. **`arguments: {}`** — an empty predicate object. UNEVALUABLE, not vacuously satisfied, for the same reason §6.1's table gives for an empty `$not`.
3. **An unrecognised predicate name** inside `arguments` (`has_keys` for `has_all_keys`). UNEVALUABLE. The predicate vocabulary is closed exactly as the rule key set is (§6.1.5), and for the same reason: a name nothing evaluates would otherwise be dropped and leave the rule wider than written.
4. **A malformed predicate value** — not a list of strings. UNEVALUABLE, per §6.1.1 case 4.

Empty predicate *arrays* are well-formed and carry ordinary set semantics: `has_key: []` is unsatisfied, `has_all_keys: []` and `has_none_of: []` are satisfied. They are not misconfigurations, merely vacuous.

**§6.1.4's precheck covers the predicate structure**, not only the `arguments` key's registry status. Cases 2–4 are decidable without a context and without running a handler, so they are precheck faults and `validate_rules()` **MUST** report them — which is what makes a malformed predicate visible at deploy time rather than at the first call that trips it.

**The condition path of an `arguments` fault descends to the offending predicate.** §6.1.4 descends into structure — a fault beneath `$or` is reported at `$or[1].k`, not at `$or` — and the reason carries over unchanged: `arguments: { has_key: ["a"], has_keys: ["b"] }` has one bad predicate among good ones, and a finding that says only `arguments` does not say which.

1. A fault attributable to one predicate — an unrecognised name (case 3) or a malformed value (case 4) — **MUST** be reported at `arguments.<predicate>`, using the name **as written**: `arguments.has_keys` for the misspelling, so the finding names the string the author typed and can be searched for.
2. A fault with no predicate to name — a non-mapping `arguments` value, or the empty object of case 2 — **MUST** be reported at `arguments`. These two are terminal: a value that is not a mapping of predicates has no predicates to walk.
3. **Every** faulty predicate in one `arguments` block **MUST** be reported, one finding each, and the walk **MUST NOT** stop at the first. §6.1.4 requires the precheck to walk the whole rule structure so that a fault is always found and always reported, and a block is part of that structure. Reporting only the first would also make the *choice* of which one to report observable, and "the first" is not a pure function of the rule: `{ has_key: "force", zzz: [...] }` has both a malformed value and an unrecognised name, and an implementation that checks names before values would report a different path from one that walks predicate by predicate. Reporting both removes the question rather than answering it.
4. Both forms compose under `$or` / `$not` exactly as any other path does: `$or[1].arguments.has_keys`.

This is a path rule, not a message rule. Findings order by path (§6.1.4), which orders a block's own findings by predicate name.

**The approval credential is excluded from the projection.** Core strips `_approval_token` before validation in Governed Assembly. Argument predicates see the same input keys when evaluating an original invocation and a matching resume.

### 6.2 Rule Matching

Implementations **MUST** perform pattern matching according to the following algorithm:

```text
Algorithm: match_pattern(pattern, module_id)

Input:
  pattern   — ACL pattern (e.g., "api.*", "*.validator.*", "executor.email.send_email")
  module_id — Module Canonical ID to match

Output:
  matched — boolean

Steps:
  1. If pattern == "*" → Return true
  2. If pattern doesn't contain "*":
     → Return pattern == module_id (exact match)
  3. Split pattern by "*" into segments
  4. Use greedy matching algorithm:
     a. pos ← 0
     b. For each segment (non-empty):
        - Find segment in module_id[pos:]
        - If not found → Return false
        - pos ← Found position + len(segment)
     c. If pattern doesn't end with "*" → module_id must end with last segment
  5. Return true

Complexity: O(m × n), where m is pattern length, n is module_id length
```

**A08 has exactly one metacharacter.** `*` is a wildcard; **every other character is a
literal**, `?`, `[`, `]`, `{`, `}` and `\` included. A08 is deliberately *not* A25
(§9.2.3), which is the matcher for every other pattern-valued value in this specification
and which also honours `?`. The two surfaces do not overlap: A08 matches module IDs in ACL
rules and in `match_modules` (§5.16); A25 matches filenames, field names, event types and
`path_filter`. Keeping A08 narrow is a security decision, not an oversight — see §6.2.2
for the one observable consequence and the diagnostic that closes it.

```yaml
rule_matching:
  # Wildcard support
  wildcards:
    - "*"           # Match any
    - "api.*"       # Match all under api
    - "*.validator.*"  # Match validator in any layer

  # Evaluation order: first-match-wins
  order: "Rules are evaluated in definition order; the first matching rule determines the decision"
```

### 6.2.1 Compound Operators in Pattern Arrays

The `callers` and `targets` pattern arrays **MAY** use the compound operators `$or` and
`$not` as the **first element** to alter the default OR-of-patterns semantics.

| Form | Operands | Semantics |
|---|---|---|
| `[p1, p2, ...]` | at least 1 | The default. **MUST** match the module ID if any of `p1, p2, …` matches. |
| `["$or", p1, p2, ...]` | at least 1 | **MUST** match the module ID if any of `p1, p2, …` matches. Observably equivalent to a flat list (which is also OR-ed) but documents intent explicitly. |
| `["$not", p]` | exactly 1 | **MUST** match the module ID if `p` does **not** match. |

**A pattern array is FLAT. The operators do not nest and there is no precedence.** An
operand is always a plain pattern string, never a nested array and never another operator.
There is exactly one operator position — index 0 — and everything after it is an operand.
`$or` and `$not` therefore have **two different grammars** in this specification, and only
one of them nests:

| | in `conditions` (§6.1.1) | in a pattern array (this section) |
|---|---|---|
| operand | a condition **object** | a pattern **string** |
| nesting | arbitrary — `$or[1].$not.k` is a defined path (§6.1.4) | **none** |
| how many operators per expression | any number, at any depth | exactly one, at index 0 |

A reserved token at any index other than 0 is therefore **not** a nested operator and
**not** a usable pattern: `["$or", "$not", "a"]` is not "or-of-not", and
`["a", "$not", "b"]` is not "a, but not b". Both are rejected — see the closure below.
Rejecting the token outside index 0 is what makes the reserved-token guarantee hold by
construction: no pattern array can carry `"$or"` or `"$not"` as a literal pattern.

**Not every intent is expressible in one pattern array, and that is deliberate.**
`NOT (a OR b)` has no single-array form: `$not` takes exactly one operand and the array's
own combinator is OR, so there is no way to write "neither `a` nor `b`" as one field. Use a
glob when the excluded patterns share a prefix, and otherwise **first-match-wins with two
rules**, which is the idiom §6.3 already provides:

```yaml
rules:
  # "everything except executor.secrets.a and executor.secrets.b"
  - callers: ["*"]
    targets: ["$or", "executor.secrets.a", "executor.secrets.b"]
    effect: deny
    description: "Excluded targets, refused first"
  - callers: ["*"]
    targets: ["*"]
    effect: allow
    description: "Everything else"
default_effect: deny

audit:
  enabled: true
  include_denied: true
  log_level: info
```

!!! warning "The two-rule form is not a drop-in replacement inside an existing rule list"
    The two forms differ in what happens to the excluded calls. `["$not", p]` makes the
    rule **not match** `p`, so evaluation **continues** and a later rule may still decide
    it. A leading `deny` on `p` **ends** the scan for `p`. They agree only when nothing
    after the rule could have matched `p` and `default_effect` would have refused it
    anyway — which is true of the complete policy above and is **not** true in general.
    Inserting a leading `deny` into an existing rule list changes the decision for every
    call that a later rule was written to allow. Rewriting a rule into this form is a
    change to the policy's order, not a local substitution.

**Worked examples.** Every legal form, and every form that looks legal and is not:

```yaml
# ---- legal ----
targets: ["executor.*"]                       # one pattern
targets: ["api.*", "worker.*"]                # OR, implicitly
targets: ["$or", "api.*", "worker.*"]         # OR, explicitly — same meaning, states intent
targets: ["$or", "api.*"]                     # one operand under $or is legal, if pointless
targets: ["$not", "executor.secrets.*"]       # "anything that is not executor.secrets.*"

# ---- rejected: arity (§6.2.1 closure) ----
targets: []                                   # no operands — matches nothing, so the rule is no rule
targets: ["$or"]                              # OR over nothing
targets: ["$not"]                             # negation of nothing
targets: [""]                                 # the empty pattern matches no legal module ID
targets: ["$not", "a", "b"]                   # $not takes EXACTLY one operand — write two rules

# ---- rejected: a reserved token outside index 0 (there is no nesting) ----
targets: ["$or", "$not", "a"]                 # NOT "or-of-not"
targets: ["api.*", "$not", "cli.*"]           # NOT "api.* but not cli.*". No such form exists.

# ---- legal, but reported by validate_rules() as matching nothing (§6.2.1 tier 2) ----
targets: ["$not", "*"]                        # "not everything" is well-formed and matches nothing
```

**Arity is part of the form, and the set of arities is closed.** A pattern
array **MUST** carry at least one operand and every element **MUST** be a non-empty string:
`callers` and `targets` **MUST NOT** be empty, no element **MUST** be the empty string,
`$or` at index 0 **MUST** be followed by at least one pattern, `$not` at index 0 **MUST**
be followed by exactly one, and `$or` / `$not` **MUST NOT** appear at any index other
than 0. A rule violating any of these **MUST** be rejected
with `ACLRuleError`, naming the field (`callers` / `targets`) and the rule index wherever
the entry point has one — a rule under construction has no position yet, and an
implementation **MUST NOT** invent one (§6.1.5). It **MUST** be rejected at **every** entry
point that accepts a rule — file loading, direct construction, and runtime insertion — on
§6.1.6 rule 3's reasoning, which applies here unchanged. **Closing the entry points is the
mechanism**, exactly as it is for the `effect` value set. `schemas/acl-config.schema.json`
declares the same closure (`$defs/PatternArray`).

!!! danger "A pattern array with no operands is not a narrow rule; it is no rule"
    Read as a scope decision, `[]`, `["$or"]` and `["$not"]` match nothing, so the rule is
    inert and the decision tracks `default_effect` exactly. On an `allow` rule that is
    merely useless. On a `deny` rule under `default_effect: allow` it is a **fail-open**:
    the call the operator wrote the rule to block is permitted, by a rule that loaded
    without error. A YAML file reaches this shape — `ACL.load` rejects an **omitted**
    `callers` / `targets` as a missing field, and it is this closure that rejects an
    **empty** one.

    No single non-match can be called fail-closed: which direction "does not match" points
    is decided by the rule's `effect` (§6.1.1).

**`$not` takes exactly one operand.** The only other available reading — consult `p1` and
ignore the rest — makes the form silently **wider than written**:
`targets: ["$not", "secrets.a", "secrets.b"]` on an `allow` rule would read as "anything
but `secrets.a`", and `secrets.b` — the second target the operator excluded — would be
**granted**. A future version **MAY** define the multi-operand form as
`NOT (p1 OR p2 …)`, which is the reading an operator writing it already has; rejecting it
now is what keeps that option open, because nothing can come to depend on another reading
in the meantime.

**A well-formed array that can still match nothing is reported, not rejected.** Closing the
arities above does not exhaust the shapes that make a rule inert, and an implementation
**MUST NOT** read the closure as though it did. A pattern array that is well-formed under
every rule above and that **matches no legal module ID for any input** is a rule that
protects nothing, and `validate_rules()` (§6.1.2) **MUST** report it — with the same finding
shape as a structural fault: path `callers` / `targets`, a **null** key, and both
resolvability flags `false`. It **MUST NOT** be rejected and **MUST NOT** change any access
decision.

The criterion is normative and the list is a **minimum**, not a closed set. Every
implementation **MUST** detect at least:

- `["$not", p]` where `p` matches every module ID — `*`, `**`, or any pattern consisting
  only of wildcards. `!true` is false for every input, so the rule fires for nothing.
- `["@external"]` as a **`targets`** pattern. `@external` is the caller-side sentinel §6.5
  substitutes for a null `caller_id`; no module ID is `@external`, so as a target pattern it
  matches nothing. It remains entirely legal in `callers`, which is what it is for.

The array is judged **as a whole**, never element by element. The criterion is that *the
array* matches no legal module ID, so a flat or `$or` array is reported only when **every**
operand is unmatchable: `targets: ["@external"]` is reported and
`targets: ["api.*", "@external"]` is **not**, because `api.*` still matches. The MUST-detect
list above names whole-array shapes and would otherwise be readable as "report any
occurrence of the token", which would report a rule that works.

An implementation **MAY** report further shapes it can prove match nothing. Divergence in
this finding set between implementations is **acceptable and expected**, and is the reason
this is a validator finding rather than a rejection: §6.1.4's determinism guarantee binds
precheck-origin diagnostics because they feed `handler_error` and the decision, and tier-2
findings feed neither. A rejection whose predicate differed between implementations would
mean the same ACL file loads in one language and fails in another, which is the
cross-language split §6.1.5 exists to prevent. §6.1.3's sentence governs: *this is
diagnostics, not enforcement.*

**The backstop, for the route no entry point covers.** A value that arrives outside the
entry points — assigning `callers` or `targets` on a rule that has *already been accepted
through an entry point*: installed inside a live `ACL` and mutated afterward through an
accessor the caller already holds a reference to — is outside what a rejection reaches,
because no entry point runs again once that point is past. This is narrower than "any rule
object currently holding a bad value": a rule mutated before it is *first* offered to an
entry point — `ACL`'s own constructor included, since it accepts a list of rule objects
exactly as `add_rule` accepts one — **MUST** still be rejected there like any other
malformed rule reaching that entry point. Only a rule already past every entry point is left
to this backstop. Unlike an unrecognised `effect`, which once the entry points are closed is
never read again, a mutated pattern array **is** read: the matcher consults it on the next
`check()`. A pattern array that reaches evaluation violating any clause of the closure above
is therefore a **precheck fault** under §6.1.4.1, on the same terms as a malformed type:
the rule's scope is unreadable, the rule is UNEVALUABLE, and §6.1.1's effect table decides
— a `deny` rule takes effect and denies, an `allow` rule does not match and **MUST NOT**
grant. `validate_rules()` (§6.1.2) **MUST** report it as §6.1.3 rule 3's keyless structural
fault: path `callers` / `targets`, a **null** key, and both resolvability flags `false`.

An arity fault is a malformed pattern field like any other, with no partially-readable
tier. In particular §6.1.1 rule 5's "unknowable scope counts as scope" applies unchanged:
a rule carrying `approval: required` whose pattern field is malformed **MUST** raise the
pending requirement. `targets: []` is legible as an empty scope in a way `targets: 3` is
not, and an implementation **MUST NOT** act on that difference — deciding per fault kind
whether a field is "readable enough" is a per-implementation judgement call, and the
direction it would resolve is toward asking a human less often.

**Two points of order.**

1. **`add_rule` re-validates the rule it is handed.** A rule offered to runtime insertion **MUST** be validated at that moment, whatever its history — including a rule that was well-formed when constructed and has since had `callers` or `targets` assigned. An implementation **MUST NOT** rely on the rule type's own construction-time check to cover this entry point. §6.1.5 leaves mutation-then-use of `effect` to a **MAY**, which is sound there because a closed `effect` is never read again; a pattern array **is** read, by the matcher, on the next `check()`.
2. **Validation order is `effect` → `approval` → `callers` / `targets`, and rule index dominates all three.** A rule that is bad on more than one axis **MUST** be refused for the first axis it fails, and a rule set with more than one bad rule **MUST** be refused for the **lowest-indexed** bad rule — an implementation **MUST NOT** sweep one axis across every rule before looking at the next axis. **"Axis" here means every per-rule check the entry point performs, not only the three named above.** A loader has others that the other entry points cannot have — the rule key set (§6.1.5), a missing `callers` / `targets`, the value types — and each is an axis for this purpose: a file carrying `effect: "Allow"` on rule 0 and an unknown key on rule 1 is refused for rule 0. Both halves are required for the same reason: so one file produces one error, whichever entry point it arrives through and whichever implementation reads it.

    The pattern fields are **one axis**, covering §6.1.4.1's type fault and this section's shape closure together, and `callers` precedes `targets` throughout. Within the axis the type fault comes first — a value must be a list of strings before its arity means anything — **wherever both can surface**, which is a loader (it rejects both) and the precheck (it reports both). An entry point that accepts an already-built rule object rejects the shape fault and leaves the type fault to §6.1.4.1's precheck; that asymmetry is deliberate, and is why this sentence is scoped rather than absolute.

    **`default_effect` is judged before any rule.** It is not a rule and has no index, so the ordering above does not reach it — yet a file wrong in both `default_effect` and a rule is precisely the "one file, one error" case this paragraph exists for, and would otherwise name the rule at one entry point and `default_effect` at another. It **MUST** be validated first, at every entry point that accepts one — **first meaning ahead of the file-level checks on the `rules` collection itself**, not merely ahead of the individual rules. A document that is both missing `rules` and carrying an unrecognised `default_effect` is refused for the `default_effect`. That boundary is stated because it is the one place "first" is genuinely ambiguous; a doubly malformed document is refused either way, and only the message differs, which is exactly what this paragraph makes deterministic.

**Reporting order is a separate question.** `validate_rules()` (§6.1.2 rule 3) orders findings by rule index, then **lexicographically by path**, so a pattern fault **interleaves** with condition faults — `$or[0].k` before `callers` before `roles` before `targets` — rather than being grouped ahead of them. Point 2 above governs which single refusal a *rejecting* entry point raises; it does not regroup what a *reporting* validator returns.

**At most one finding per field, and the closure wins.** A field that fails the closure above is reported for that failure and **MUST NOT** also be reported as never-matching: the never-matching criterion presumes a well-formed array, so evaluating it against a malformed one is meaningless. Without this, implementations agree on every decision and disagree on finding *counts*.

### 6.2.2 `?` in an ACL Pattern Is Dead, and MUST Be Reported

A08 (§6.2) has exactly one metacharacter, `*`. `?` is a literal, and §2.7's grammar
forbids `?` in a module ID, so **an ACL pattern containing `?` matches nothing and can
never match anything.** In a `deny` rule that is a guard which protects nothing; in an
`allow` rule it is a grant that never fires and sends its author looking elsewhere. Either
way the author meant a wildcard — `?` is a wildcard in every other pattern surface this
specification defines (A25, §9.2.3) — and got a rule that is silently inert.

1. Loading a rule set **MUST NOT** fail on such a pattern. It **MUST** emit a warning
   naming the rule index, the field (`callers` / `targets`) and the pattern as written.
2. `validate_rules()` (§6.1.2 rule 3) **MUST** report it, at the path of the offending
   field, ordered with every other finding by rule index then path.
3. The pattern's **meaning is unchanged**: `?` stays a literal and the rule keeps matching
   nothing. This clause adds a diagnostic and changes no decision — deliberately, because
   the alternative (promoting `?` to a wildcard in A08) would widen `allow` rules that are
   otherwise inert, and a change to an authorization matcher does not widen access without
   an operator's consent.

This is the same shape as §6.1.2's unregistered-condition-key rule: a policy statement
that cannot do what its author intended is a deploy-time finding, never a silent one, and
never a load-time failure that would break bootstrap ordering.

### 6.3 Rule Evaluation Algorithm

Implementations **MUST** evaluate ACL rules using a **first-match-wins** strategy. Rules are evaluated in definition order (not sorted by priority). The first rule whose patterns match the caller_id and target_id determines the access decision.

**Naming Convention:**
- **Wire Format (JSON)**: All data transfer structures (e.g., Audit Logs, Context sync) **MUST** use `snake_case` (e.g., `caller_id`, `target_id`).
- **SDK Surface**: Implementations **SHOULD** use idiomatic naming (e.g., `callerId` in TypeScript, `caller_id` in Python).

```text
Algorithm: evaluate_acl(caller_id, target_id, rules, default_effect, context)

Input:
  caller_id      — Caller module ID (null means external call, treated as "@external")
  target_id      — Called module ID
  rules          — Rule list (evaluated in definition order)
  default_effect — Default policy ("allow" | "deny")
  context        — Execution context (optional, used for condition evaluation)

Output:
  decision — { effect: "allow" | "deny", matched_rule: Rule | null }

Steps:
  1. effective_caller_id ← caller_id ?? "@external"
  2. For each rule ∈ rules (in definition order):
     a. caller_matched ← false
        For each pattern ∈ rule.callers:
          If pattern is "@external" and caller_id is null → caller_matched ← true; break
          If pattern is "@system" and context.identity.type == "system" → caller_matched ← true; break
          If match_pattern(pattern, effective_caller_id) → caller_matched ← true; break
     b. target_matched ← false
        For each pattern ∈ rule.targets:
          If match_pattern(pattern, target_id) → target_matched ← true; break
     c. If caller_matched and target_matched:
        If rule.conditions is not empty:
          verdict ← evaluate_conditions(rule.conditions, context)
              // verdict ∈ { SATISFIED, UNSATISFIED, UNEVALUABLE }   (§6.1.1)
          If verdict is UNSATISFIED → continue
          If verdict is UNEVALUABLE:
            record handler_error on the audit entry and warn (§6.1.1)
            If rule.effect == "deny" → Return { effect: "deny", matched_rule: rule }
            Else                     → continue          // an allow rule MUST NOT grant
        → Return { effect: rule.effect, matched_rule: rule }
  3. Return { effect: default_effect, matched_rule: null }

Complexity: O(R × P), where R is number of rules, P is average patterns per rule
```

`evaluate_conditions` returns three outcomes, not two. `UNSATISFIED` means a handler answered "no"; `UNEVALUABLE` means no answer was obtainable — see §6.1.1 for the principle that decides it and the situations it covers. An implementation whose evaluator returns a plain boolean **MUST** carry the distinction some other way (a sentinel, an out-parameter, a typed result); collapsing the two is the defect §6.1.1 exists to prevent.

#### 6.3.1 Audit Entry

When an audit sink is active, each ACL evaluation produces one decision record, subject to the default sink's delivery filter in §6.3.2. The wire format is `snake_case` per §6.3; SDK surfaces **MAY** use idiomatic field names (`callerId` in TypeScript).

| Field | Type | Description |
|---|---|---|
| `timestamp` | `string` | ISO 8601 timestamp of the decision |
| `caller_id` | `string` | Effective caller (`@external` when the call had none) |
| `target_id` | `string` | Module ID being accessed |
| `decision` | `"allow" \| "deny"` | The returned decision |
| `reason` | `"rule_match" \| "default_effect" \| "no_rules"` | Which branch of §6.3 produced the decision |
| `matched_rule` | `string \| null` | The matched rule's `description`, snapshotted |
| `matched_rule_index` | `integer \| null` | Index of the matched rule in definition order |
| `identity_type` | `string \| null` | Identity type from the context, when present |
| `roles` | `list[string]` | Identity roles from the context; empty when absent |
| `actor_id` | `string` | Current actor ID for a scope-enabled identity (§6.11) |
| `subject_id` | `string` | Root subject ID for a scope-enabled identity (§6.11) |
| `delegation_depth` | `integer` | Active delegation depth for a scope-enabled identity (§6.11) |
| `call_depth` | `integer \| null` | Length of `context.call_chain`, when present |
| `trace_id` | `string \| null` | Trace ID from the context, when present |
| `handler_error` | `string \| null` | Non-null **if and only if** a condition was unevaluable (§6.1.1). **MUST** name each unevaluable condition's **path** (§6.1.4) and the reason, ordered and separated as §6.1.1 rule 2 requires. |
| `approval_required` | `boolean` | Whether this call must be put to a human (§6.1.6): the deciding rule's own requirement, union any pending requirement an unevaluable `allow` rule raised (§6.1.1 rule 5). Always `false` when `decision` is `deny`. `true` with `matched_rule_index: null` when `default_effect: allow` carries a pending requirement (§6.9 row 2); otherwise `false` when no rule matched. Carried beside `decision` rather than as a third `decision` value, because `decision` is a string downstream consumers parse (§6.9 row 7). |

`handler_error` is what makes §6.1.1's two outcomes distinguishable after the fact: a rule that did not match because a handler said "no" leaves it null; a rule that did not match — or that denied — because no answer was obtainable leaves it set. An implementation **MUST NOT** set it for an ordinary `UNSATISFIED` condition.

Two scoping notes, because the "if and only if" above binds to *conditions*, not to the decision:

- `handler_error` is recorded **per `check()`**, while `matched_rule` / `matched_rule_index` describe the rule that produced the decision. When one rule is unevaluable and a **later** rule decides, a single audit entry legitimately carries a `handler_error` from one rule and a `matched_rule_index` from another. Read them as "what went wrong during this check" and "what decided this check" — they are not required to refer to the same rule.
- A rule can end UNSATISFIED while a condition inside it was unevaluable, which is why the "if and only if" cannot be read as binding to the outcome. §6.1.4 guarantees precheck-origin entries are present regardless of short-circuiting; execution-origin entries depend on what was reached.

#### 6.3.2 Audit Delivery (`audit:` in the ACL file)

§6.3.1 specifies the **record**. This section specifies **delivery**: which sink receives
the record, what the ACL file's `audit:` block configures, and what happens when delivery
fails (D-66).

Configure ACL decision logging in the ACL file's `audit:` block. The ACL loader reads it alongside the rules. The host configures Core's execution audit separately through `AuditSink`.

**Requirements:**

1. **There is exactly one effective sink, never two.**

   | Condition | Effective sink |
   |---|---|
   | `ACL(audit_logger=…)` supplied | that callback |
   | no callback, and the ACL file **declares** `audit:` with `enabled: true` | the default sink (requirement 2) |
   | otherwise | none — no audit records are produced |

   A supplied callback receives **every** entry, allow and deny alike, and **MUST NOT**
   be narrowed, levelled or silenced by the `audit:` block: `enabled`, `include_denied`
   and `log_level` configure the default sink and nothing else. An API argument beats
   configuration, and the alternative is worse than inconsistent — `include_denied:
   false` in a file would silently truncate a compliance sink a developer installed
   deliberately.

   When a callback is supplied **and** the ACL file declares an `audit:` block,
   implementations **MUST** emit one diagnostic per ACL construction naming **every**
   field that does not apply, not only the most visible one.

2. **Declaration activates the default sink, not the default value.** `enabled`
   defaults to `true`, so a merged-view reading would switch on a log record per ACL
   check for every ACL file, on projects that asked for none. The default sink is active
   **only when the document declares an `audit:` block**. An ACL file with no
   `audit:` block **MUST** produce no audit output unless a callback is supplied.

   The default sink emits one record per decision, through the implementation's own
   logging facility, at `log_level`, under the stable event name **`apcore.acl.audit`**.
   The record **MUST** carry the applicable §6.3.1 fields as
   **structured data under their `snake_case` wire names**, not as an interpolated
   message string. Without that, each language's logging facility produces a different
   "structured record" from one specification, and nothing downstream can consume all of
   them. How the host renders the structured record is the host's business; which fields
   exist under which names is not.

3. **Delivery MUST NOT change the access decision.** For every **recoverable** delivery
   failure, an implementation **MUST** return the `AccessDecision` it computed. A fatal
   process termination is outside this guarantee: a Rust callback is
   `Fn(&AuditEntry)` with no error channel, so only an unwinding panic can be contained
   and a build with `panic = "abort"` cannot be.

   This delivery rule applies to Kit's ACL decision record. Core's [execution audit contract](https://apcore.apstack.org/spec/0.35-core-contracts/#3-p0-2-unified-audit-contract-and-real-side-effect-failure-semantics) governs whether dispatch can proceed after an audit failure.

4. **The callback MUST be synchronous.** An `async` callback returns a coroutine or an
   unawaited `Promise`, so its failure surfaces after the decision has already been
   returned — outside the containment requirement 3 promises, and in TypeScript as an
   unhandled rejection. Implementations **MUST** treat a callback that returns an
   awaitable as an invalid delivery, emit one diagnostic, and continue. A callback that
   needs to do asynchronous work **SHOULD** enqueue the entry and return.

5. **Diagnostics for a failing sink are suppressed after the first**, scoped to **one
   ACL instance and one effective sink configuration**. This keeps diagnostic volume independent
   of the `check()` rate while a sink is down. Replacing the sink
   or reloading a configuration that changes it starts a new scope, so a new failure is
   never hidden behind an old one.

6. **`include_denied` filters the default sink's deliveries.** `true` (the default)
   delivers every entry; `false` withholds entries whose `decision` is `deny`. Because
   that withholds the security-relevant half, an ACL file setting it to `false`
   **MUST** emit a diagnostic once for each configuration load that sets it to `false`,
   for the same reason as §5.16 requirement 7. The setting remains valid.

7. **Reload refreshes the block and preserves the callback.** `reload()` re-reads the
   ACL file and **MUST** apply the new `audit:` configuration to the default sink. It
   **MUST NOT** replace or remove a programmatic callback, which was never read from the
   file.

8. **The block is validated, and nothing else about the file becomes stricter.** The
   `audit:` subtree **MUST** be validated against `$defs/AuditConfig` in
   `schemas/acl-config.schema.json` — types and unknown keys inside the block — and a
   violation is a load-time `CONFIG_INVALID`. Every **other** unrecognised root key in
   an ACL file **MUST** keep being ignored. This section wires one block; it is not
   unknown-key closure for ACL files, for the same reason §9.2.4.1's notice is scoped to
   `audit` alone.

### 6.4 Pattern Specificity Scoring

When further distinguishing rules within same priority is needed, implementations **SHOULD** calculate pattern specificity score:

```text
Algorithm: calculate_specificity(pattern)

Input:
  pattern — ACL pattern string

Output:
  score — Specificity score (integer, higher = more specific)

Steps:
  1. If pattern == "*" → Return 0
  2. segments ← Split pattern by "."
  3. score ← 0
  4. For each segment:
     a. If segment == "*" → score += 0
     b. If segment contains "*" (partial wildcard) → score += 1
     c. If segment doesn't contain "*" (exact match) → score += 2
  5. Return score
```

### 6.5 Edge Case Handling

| Scenario | Behavior | Level |
|------|------|------|
| `caller_id` is null | Treat as `@external` | **MUST** |
| `rules` is empty | Use `default_effect` | **MUST** |
| `callers` or `targets` shape is outside §6.2.1 — empty, an empty element, `$or` with no operands, `$not` with none or more than one, or a reserved token away from index 0 | Rejected with `ACLRuleError` at every entry point (§6.2.1) — `ACL`'s own constructor included, on whatever rule objects it is handed, regardless of when or how they were built; unevaluable → §6.1.4.1 only if assigned onto a rule already installed inside a live `ACL` and mutated after the fact | **MUST** |
| Conditions present but no context provided | Rule does not match; **SHOULD** warn (see below) | **MUST** |
| `callers` or `targets` is not a list of strings | Unevaluable → §6.1.4.1 — **MUST NOT** be read as a pattern set | **MUST** |
| Condition key has no registered handler | Unevaluable → §6.1.1 | **MUST** |
| Condition handler raises / throws / panics | Unevaluable → §6.1.1 | **MUST** |
| Async condition handler unresolvable on sync `check()` | Unevaluable → §6.1.1 | **MUST** |
| Module calls itself | Perform ACL check normally | **MUST** |

!!! warning "A conditional `deny` rule does not fire for a call that carries no context"
    "Conditions present but no context provided → rule does not match" is **not** an
    §6.1.1 unevaluable condition, and deliberately so: calling with no context is a
    legitimate, expected shape for external entry points, not a misconfiguration.
    Treating it as an evaluation failure would flip the decision for every
    `@external` call that meets a conditional `deny` rule.

    This row applies only to a rule that **passes §6.1.4's precheck**. The precheck
    is context-independent and runs first, so a rule that is *malformed* — a
    misspelled key, a `$or` that is not a list, a `conditions` that is not a mapping
    — is unevaluable and takes §6.1.1's path even when the call carried no context.
    The distinction is between a question this caller did not supply the input for
    (§6.5, non-match) and a question nobody can answer (§6.1.1, resolve toward
    refusing access).

    The consequence still has to be designed around. A rule such as
    `effect: deny` + `conditions: {identity_types: [contractor]}` blocks nothing at
    all when the caller supplies no identity — it is not a backstop. Express a
    backstop as an unconditional `deny` rule, or as `default_effect: deny`, and use
    conditional rules to carve exceptions **out** of it. Implementations **SHOULD**
    warn the first time a conditional rule is skipped for want of a context,
    naming the rule index and its `effect`.

### 6.8 ACL Introspection {#68-acl-introspection-v1230-101}

An ACL enforces two things: an ordered rule list and a `default_effect`. Both are decisions an operator made, and both **MUST** be readable back from the loaded object.

| Accessor | Returns | Level |
|---|---|---|
| `default_effect` | The effective default, `"allow"` or `"deny"` | **MUST** |
| `rules` | The current rule list, in definition order | **MUST** |

1. Both **MUST** be reachable from application code through a documented public path. A field that is `private`, `#`-prefixed, or non-`pub` does not satisfy this, and neither does a leading-underscore name (see [API Surface & Naming Conventions §3](https://apcore.apstack.org/spec/api-surface-conventions/)).
2. Both **MUST** be pure reads: they **MUST NOT** emit an audit event and **MUST NOT** mutate state.
3. Both **MUST** return without leaving the caller holding a lock. An accessor **MAY** acquire the ACL's lock internally, take its copy, and release it before returning — that is the intended implementation, not a violation. What is forbidden is handing the caller a guard, a borrow, or any value whose validity depends on a lock the caller must later release; a caller **MUST** be able to invoke either accessor from inside an audit logger or a condition handler without deadlocking.
4. `rules` **MUST NOT** hand out a reference through which the caller can mutate the ACL's own list. Return an immutable view or a copy, taken under the same snapshot discipline `check()` uses (§6.3) — which is rule 3's brief internal acquisition, not a held lock.
5. After `reload()`, both accessors **MUST** reflect the reloaded file. They read the live object, never a cached parse.

**Rationale.** Tooling that reports or audits the enforced policy — an admin surface, a preflight report, a linter for the rules §6.1.2 flags — would otherwise have to re-read and re-parse the ACL file to recover a value the loaded object already holds. That second copy can drift from the object across `reload()`, and where the field is `private` or non-`pub`, re-parsing is not merely wasteful but the only option available.

#### 6.8.1 `AccessDecision` — the structured result {#681-accessdecision-the-structured-result-v1280-108}

`check()` returns a boolean, which can carry authorization but not the second axis of §6.1.6. Implementations **MUST** provide a structured accessor alongside it, sync and async:

| Member | Meaning |
|---|---|
| `access` | `allow` / `deny` — the authorization decision alone (§6.3) |
| `approval_required` | whether **this call** must be put to a human before it runs |
| `matched_rule_index` | index of the rule that decided access, as in §6.3.1 |
| `reason` | which branch of §6.3 produced the decision, as in §6.3.1 |

The noun is fixed across SDKs; the shape is idiomatic per [API Surface & Naming Conventions §4](https://apcore.apstack.org/spec/api-surface-conventions/). The boolean entry points remain alongside it.

**The boolean MUST fail closed on an approval requirement.** A decision resolving to `allow` with `approval_required: true` **MUST** make `check()` return `false`. This is a property of the **decision**, not of the matched rule: the requirement may be a pending one raised by an unevaluable rule that did not itself match, or carried through `default_effect: allow` (§6.1.1 rule 5), and the boolean **MUST** fail closed on those identically.

`check()` is public API consumed by callers that are not the Executor — tooling, preflight helpers, third-party integrations — and such a caller can only read a boolean as "let it through / do not". Returning `true` would let it execute a call the ACL said needed a human. Returning `false` is wrong in the benign direction: the caller sees a refusal where the truth was "ask first". Kit's `ACLAuthorizer` uses the structured result and carries the requirement into Core's approval gate.
