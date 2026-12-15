---
description: "Normative apcore-kit/config specification: framework defaults, environment overrides, validation, Config Bus namespaces, mounts, unified files, typed access, and built-in registrations migrated from apcore PROTOCOL_SPEC §9.1–§9.15."
---

# Configuration and Config Bus Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC
> §9.1–§9.15 (Configuration Specification and Config Bus) in the 0.35 / 0.3 split.
> **Core boundary:** `apcore` consumes typed options and pure-memory values. File
> loading, environment access, namespace registration, mounts, config discovery, and
> hot reload live in `apcore-kit/config`.
> **Implementation:** `apcore_kit.config`, `apcore-kit/config`, `apcore_kit::config`.

## 9. Configuration Specification {#9-configuration-specification}

!!! info "Layer ownership"
    This document is the normative `apcore-kit/config` specification. Core remains
    zero-I/O and performs no global `APCORE_*` environment reads; a host resolves the
    Config Bus here and passes typed values into Core. See the
    [0.35 Migration Ledger](https://apcore.apstack.org/spec/0.35-migration-ledger/).

### 9.1 Framework Configuration {#91-framework-configuration}

apcore.yaml is the core configuration file of the framework. Implementations **MUST** validate configuration files according to the following JSON Schema.

**What is required, and why so little is.** A key is required **only when it has no canonical default** — that is, only when omitting it leaves a value the framework cannot supply. By that rule exactly two keys are required: `version` and `project.name`. Every other key in this section either carries a default in `https://github.com/apstack/apcore-kit/blob/main/schemas/defaults.schema.json` (`extensions.*`, `schema.*`, `acl.*`, `executor.*`, `sys_modules.*`, `observability.*`, `stream.*`) or is optional outright, so requiring it would reject a configuration the framework can resolve perfectly well.

The `MUST` markers in the example below therefore mean "this key is normative and its default is fixed", **not** "the file is invalid without it". Only `version` and `project.name` make a file invalid by their absence — `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json` declares exactly those two in its `required` array.

Requiredness is evaluated against the **declared** document, before defaults are merged. A required-field check run after the default table has been merged can never fail, because the merge has already supplied every key.

**What "declared" means.** The declared document is everything supplied by *someone* — the configuration file, environment-variable overrides (§9.2), runtime `set()`, and `mount()` — and excludes exactly one thing: the framework's own default table. Implementations **MUST** expose this view (`Config.get_declared()` / `getDeclared()` / `Config.declared`) and **MUST** use it for the required-field check.

Environment overrides count as declaration. `APCORE_PROJECT_NAME=my-app` against a file that omits `project.name` **MUST** satisfy the requirement: the operator has supplied the value, and a container deployment that configures entirely through the environment is a first-class case, not a degraded one. Only the default table is excluded, because a default is the framework answering its own question.

**apcore.yaml Complete JSON Schema Definition:**

Keys marked *No effect* are declared and accepted but read by no implementation; keys marked *Deprecated* are additionally scheduled for removal (§9.2.4).

```yaml
# apcore.yaml — Complete configuration structure and constraints

$schema: "https://apcore.dev/config/v1"   # Editor/validator hint — no effect at runtime
version: "1.0.0"                    # REQUIRED — no default exists

# Project information
project:
  name: "my-ai-project"             # REQUIRED — no default exists (pattern: ^[a-z][a-z0-9_-]*$)
  version: "0.1.0"                   # SHOULD use semver. Reported by system.health.summary.

# Extension configuration
extensions:
  root: "./extensions"               # MUST (default: "./extensions")
  auto_discover: true                # Deprecated, no effect — see §9.2.4
  lazy_load: true                    # MAY, lazy loading (default: true). No effect — read by no implementation
  follow_symlinks: false             # MUST NOT default true (default: false)
  max_depth: 8                       # SHOULD, max scan depth (default: 8, max: 16)
  ignore_patterns:                   # MAY, additional ignore patterns
    - "*.test.*"
    - "*.spec.*"

# Schema configuration — these three keys are the whole namespace (§4.9);
# `defaults.schema.json` declares it additionalProperties: false. Strictness and
# type coercion are NOT configurable: they are properties of the contract, not
# of the host (§4.9, TYPE_MAPPING §17.3).
schema:
  root: "./schemas"                  # MUST (default: "./schemas")
  strategy: "yaml_first"             # SHOULD, loading strategy (yaml_first|native_first|yaml_only)
  max_ref_depth: 32                  # MAY, $ref max recursion depth (default: 32)

# ACL configuration
acl:
  root: "./acl"                      # MUST (default: "./acl")
  default_effect: "deny"             # MUST (default: deny) — deny|allow. Deprecated, no effect — see §9.2.4
  audit:
    enabled: true                    # SHOULD, audit logging (default: true). Deprecated, no effect — see §9.2.4
    log_level: "info"                # MAY, audit log level. Deprecated, no effect — see §9.2.4
    include_denied: true             # SHOULD, log denied calls. Deprecated, no effect — see §9.2.4

# Logging configuration
logging:
  level: "info"                      # SHOULD (trace|debug|info|warn|error|fatal). Deprecated, no effect — see §9.2.4
  format: "json"                     # SHOULD (json|text, default: json). Deprecated, no effect — see §9.2.4

# Observability configuration
observability:
  tracing:
    enabled: true                    # SHOULD (default: false — opt in)
    sampling_rate: 1.0               # MAY (0.0-1.0, default: 1.0)
    exporter: "stdout"               # MAY (stdout|otlp|jaeger)
  metrics:
    enabled: true                    # MAY (default: false — opt in). Deprecated, no effect — see §9.2.4
    exporter: "stdout"               # MAY (stdout|prometheus|otlp). Deprecated, no effect — see §9.2.4

# Middleware configuration
middleware:
  disabled: []                       # Deprecated, no effect — see §9.2.4

# Binding configuration
bindings:
  dir: "./bindings"                  # SHOULD, binding file directory (default: "./bindings")
  pattern: "*.binding.yaml"          # SHOULD, file matching pattern (default: "*.binding.yaml")

# ID Map configuration
id_map:
  auto_detect: true                  # SHOULD (default: true). No effect — read by no implementation
  overrides: null                    # MAY, path to an ID map file applied during discovery (§2.2)
```

#### 9.1.1 Default Values Summary {#911-default-values-summary}

Implementations **MUST** follow these default value conventions:

| Configuration Item | Default Value | Valid Range | Description |
|--------|--------|---------|------|
| `extensions.root` | `"./extensions"` | Valid directory path | Extension root directory |
| `extensions.max_depth` | `8` | `1..16` | Scan depth limit |
| `schema.root` | `"./schemas"` | Valid directory path | Schema root directory |
| `schema.max_ref_depth` | `32` | `1..100` | `$ref` resolution depth limit |
| `acl.root` | `"./acl"` | Valid directory path | ACL file root directory |
| `acl.default_effect` | `"deny"` | `allow`/`deny` | Default behavior when no rule matches. **Deprecated, no effect** — the ACL file's `default_effect` (§6.1) is the one read; see §9.2.4 |
| `executor.default_timeout` | `30000` (ms) | `0..600000` | Per-module execution timeout (0 means no limit) |
| `executor.global_timeout` | `60000` (ms) | `0..600000` | Global execution timeout across entire call chain (0 means no limit) |
| `executor.max_call_depth` | `32` | `1..1000` | Call chain max depth |
| `executor.max_module_repeat` | `3` | `1..100` | Max occurrences of same module in call chain |
| `observability.tracing.enabled` | `false` | `true`/`false` | Distributed tracing switch |
| `observability.tracing.sampling_rate` | `1.0` | `0.0..1.0` | Trace sampling rate — consulted only by the `proportional` and `error_first` strategies |
| `observability.tracing.strategy` | `"full"` | `full`/`proportional`/`error_first`/`off` | How the sampling decision is made (§10.7) |
| `observability.tracing.exporter` | `"stdout"` | `stdout`/`otlp`/`jaeger` | Tracing exporter (§10.1.1). `jaeger` names no implementation in any SDK and is **deprecated for removal at v2.0** |
| `observability.tracing.otlp_endpoint` | `null` | URL, or `null` | OTLP collector endpoint (§10.1.1). Read only when `exporter` is `otlp`; setting it with any other exporter is a load-time error |
| `observability.metrics.enabled` | `false` | `true`/`false` | Metrics collection switch. **Deprecated, no effect** — see §9.2.4 |
| `observability.metrics.exporter` | `"stdout"` | `stdout`/`prometheus`/`otlp` | Metrics exporter. **Deprecated, no effect** — see §9.2.4 |
| `bindings.dir` | `"./bindings"` | Valid directory path | Binding file directory |
| `bindings.pattern` | `"*.binding.yaml"` | glob-dialect pattern (A25, §9.2.3) | Binding file matching pattern, matched against the filename within `bindings.dir` |
| `id_map.auto_detect` | `true` | `true`/`false` | Auto ID mapping detection. **No effect** — read by no implementation; an ID map, when one is configured, is always applied |

**Note**:
- Configuration values exceeding ranges **MUST** be rejected in `validate_config()` (algorithm A12)
- Implementations use a **dual-timeout model**: `default_timeout` applies to each individual module execution, while `global_timeout` applies to the entire call chain from root invocation. If either timeout is exceeded, a `MODULE_TIMEOUT` error is raised.
- `timeout = 0` means disable that timeout, implementations **SHOULD** log WARN
- `max_call_depth` and `max_module_repeat` used for call chain safety checks (algorithm A20)

#### 9.1.2 Declarative Validation Limits (`validation.*`) {#912-declarative-validation-limits-validation}

**apcore does not impose limits on the content its users write. It offers them.**

The `validation.*` keys are the six constraints an operator may switch on for a project.
Every one of them is **unconstrained by default**, and every one is configurable. The
specification recommends values; it does not enforce them.

| Key | Default | Applies to | Recommendation |
|---|---|---|---|
| `validation.binding.description_max_length` | `null` — no limit | a module's `description` | 200 for a description an LLM ranks modules by; 500 where the surface tolerates it |
| `validation.binding.documentation_max_length` | `null` — no limit | a module's `documentation` | 5000 |
| `validation.binding.tags_pattern` | `null` — no constraint | each entry of a binding's `tags` | `"^[a-z][a-z0-9_]*$"`, which keeps a tag legible on every surface |
| `validation.binding.version_require_semver` | `false` | a binding's `version` | `true` for a project that publishes bindings |
| `validation.pipeline.step_name_max_length` | `null` — no limit | a pipeline step's `name` | 64 |
| `validation.pipeline.timeout_ms_max` | `null` — no limit | a pipeline step's `timeout_ms` | 300000 |

**Scope.** `validation.*` carries policy on authored content only. Technical limits are
not `validation.*` keys and are not configurable: the canonical ID grammar and its
192-character maximum (§2.7), and the surface alias constraints of the display overlay
(§5.13) — for example the 64-character maximum on `display.mcp.alias` — are fixed by this
specification and the canonical schemas.

**Example — a project opting in to every recommended limit.** Omitting the `validation:`
section, or leaving a key at its default, checks nothing.

```yaml
# apcore.yaml
validation:
  binding:
    description_max_length: 200          # null (default) = no limit
    documentation_max_length: 5000       # null (default) = no limit
    tags_pattern: "^[a-z][a-z0-9_]*$"    # null (default) = no constraint
    version_require_semver: true         # false (default) = no constraint
  pipeline:
    step_name_max_length: 64             # null (default) = no limit
    timeout_ms_max: 300000               # null (default) = no bound
```

`validation` is a top-level framework section, like `executor` or `bindings`, declared as
`$defs/ValidationConfig` in `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`; in namespace mode (§9.6.1)
it sits inside the `apcore:` section with the rest of the framework keys.

**Requirements:**

1. A key set to `null` (or, for `version_require_semver`, `false`) imposes **no** check.
   The value is not validated, and an implementation **MUST NOT** substitute a limit of
   its own. This is the default for all six.
2. A key set to a value **MUST** be enforced, and a violation **MUST** be reported as a
   validation error naming the key, the offending value's length or content, and the
   configured limit. An implementation **MUST NOT** downgrade an operator-configured
   limit to a warning: the operator asked for a limit, and a limit that only warns
   enforces nothing.
3. **A limit is checked where the value enters the system**, never at call time. A
   constraint on authored content belongs at the moment the content is read, and the key
   namespace says where that is:
   - `validation.binding.*` — in the **binding loader**, against each `BindingEntry`.
     `https://github.com/apstack/apcore-kit/blob/main/schemas/binding.schema.json` gives an entry exactly these four fields
     (`description`, `documentation`, `tags`, `version`), so the four keys map onto it
     one for one.
   - `validation.pipeline.*` — when the `pipeline:` section is **parsed**, against each
     declared step.

   A failing entry **MUST** be rejected with the binding-file or pipeline-configuration
   error the surrounding section already defines (`BINDING_FILE_INVALID` for a binding
   entry, `PIPELINE_CONFIGURATION_ERROR` for a pipeline step), naming the offending field.
   These keys add a check, not a new error taxonomy.
4. Limits count **characters**, not bytes. A description of 200 CJK characters is 200, not
   600.
5. **`tags_pattern` is a regex-dialect value** (§9.2.3): an unanchored, case-**sensitive**
   search by the host engine, inside the portable subset of §9.2.3 requirement 6c. An
   operator who means "the whole tag" writes `^…$`, exactly as the recommended value does.
   A pattern that does not compile is reported, never skipped (§9.2.3 requirement 6d).
6. **`version_require_semver` names one grammar.** A version satisfies it when it matches

   ```text
   ^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$
   ```

   which is the grammar from semver.org, unmodified. `1.0` does **not** satisfy it: the
   patch component is required. The grammar is written as a literal because naming a
   format without pinning it lets each implementation choose its own.

**Rationale for the defaults.** A limit that is right for one project's LLM-ranked module
catalogue is wrong for another's internal tooling, so the recommendations above carry the
design intent — a `description` an LLM ranks modules by wants to be short — and the operator
decides whether to enforce it. `tags_pattern` and `version_require_semver` default to off
because enforcing them by default would reject tags and versions that are otherwise valid,
such as capitalised or hyphenated tags.

**Interaction with §4.8.** §4.8's advisory guidance stands: a long `description` is not
recommended, and an implementation **MAY** warn about one independently of these keys. What
it **MUST NOT** do is reject, unless `description_max_length` is configured.

#### 9.1.3 A Declared Key MUST Reach Its Mechanism From a `Config` {#913-a-declared-key-must-reach-its-mechanism-from-a-config}

A key declared in the canonical schemas **MUST** reach the mechanism it names from a
`Config`. A facility reachable **only** through a direct constructor or function
argument **MUST NOT** carry a key in the canonical schemas.

Rationale: a key that only an argument can satisfy is accepted, validated and documented,
and does nothing when an operator sets it — while the mechanism itself works, so the
defect is invisible from inside the implementation (D-73).

**Requirements:**

1. **What counts as a configuration entry point.** Three, equally: a `Config` produced by
   a **file load**, one carrying an **environment override** (§9.2), and one
   **constructed programmatically** (`Config({…})`, `set()`). A value reaching the
   mechanism from any of them satisfies this section. What does **not** satisfy it is a
   direct argument that bypasses `Config` entirely — `Registry(id_map_path=…)`,
   `build_strategy_from_config(section, …)`, `ACL(default_effect=…)`. Those arguments
   remain legitimate; what they cannot do is stand in for the key.

2. **Precedence.** An explicit **API argument** wins over **`Config`**, which wins over
   the **declared default**. The order is fixed here so that a key with both doors wired
   resolves identically in every implementation: a caller passing the argument keeps its
   behaviour, and the key is the fallback.

3. **A key in the wrong file is the same defect.** A key declared in `apcore.yaml` whose
   mechanism reads its value from a different file does nothing when written in
   `apcore.yaml`. The remedy is to keep the declaration in the file that is read and to
   withdraw the other: `acl.default_effect` and `acl.audit.*` in `apcore.yaml` are
   withdrawn in favour of the ACL file's `default_effect` (§6.1) and `audit:` block
   (§6.3.2, §9.2.4.1) — see §9.2.4.

**Conformance.** `conformance/check_config_key_consumers.py` enforces requirement 1: a key
recorded `live` carries a behavioural probe that puts the key **into a `Config`** and
observes an effect outside it. A probe that reaches the behaviour through a direct argument
proves the behaviour exists, not that the key reaches it, and does not count. Requirement 2
is pinned per key by the precedence case each wiring fixture carries.

### 9.2 Environment Variable Override {#92-environment-variable-override}

Implementations **MUST** support overriding configuration file values through environment variables.

**Override Rules:**

| Priority | Source | Example |
|--------|------|------|
| 1 (Highest) | Environment variable | `APCORE_EXTENSIONS_ROOT=./ext` |
| 2 | Configuration file | `extensions.root: "./extensions"` |
| 3 (Lowest) | Default value | `"./extensions"` |

**Environment Variable Naming Convention:**

```text
APCORE_{SECTION}_{KEY}

Rules:
  1. Prefix APCORE_ (uppercase)
  2. Nested levels separated by a single _
  3. An underscore inside a key name is written as a double __
  4. All letters uppercase
  5. Hyphens converted to underscores

Examples:
  extensions.root               → APCORE_EXTENSIONS_ROOT
  schema.max_ref_depth          → APCORE_SCHEMA_MAX__REF__DEPTH
  executor.default_timeout      → APCORE_EXECUTOR_DEFAULT__TIMEOUT
  executor.max_call_depth       → APCORE_EXECUTOR_MAX__CALL__DEPTH
  observability.tracing.enabled → APCORE_OBSERVABILITY_TRACING_ENABLED
```

#### 9.2.1 Path-Typed Configuration Keys {#921-path-typed-configuration-keys}

A **path-typed** key is a configuration key whose value is a filesystem path. The set is **closed** and is declared by the canonical schemas: a property carrying `"x-apcore-path": true` in `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`, or in a namespace schema it references (`https://github.com/apstack/apcore-kit/blob/main/schemas/sys-modules.schema.json`), is path-typed, and no other key is.

| Key | Environment variable | Default |
|---|---|---|
| `extensions.root` | `APCORE_EXTENSIONS_ROOT` | `"./extensions"` |
| `extensions.roots[]` (string form) and `extensions.roots[].root` | — (list-valued; see note) | — |
| `schema.root` | `APCORE_SCHEMA_ROOT` | `"./schemas"` |
| `acl.root` | `APCORE_ACL_ROOT` | `"./acl"` |
| `bindings.dir` | `APCORE_BINDINGS_DIR` | `"./bindings"` |
| `id_map.overrides` | `APCORE_ID__MAP_OVERRIDES` | `null` (no ID map) |
| `sys_modules.control.overrides_path` | `APCORE_SYS_CONTROL_OVERRIDES__PATH` | `null` (no overrides file) |

`id_map.overrides` and `sys_modules.control.overrides_path` are path-typed (D-138).

**Requirements:**

1. Implementations **MUST** expose this set through a public, readable accessor (a constant, function, or equivalent) so that a consumer can ask *which* configuration values are paths without hardcoding the answer.
2. A key added to §9.1 whose value is a filesystem path **MUST** carry the `x-apcore-path` marker in the same change that adds it. A path-valued key without the marker is a specification defect, not an implicit exclusion.
3. `extensions.roots` is list-valued: every element is path-typed, in both the bare-string form and the `{ root, namespace }` form. §9.2's scalar environment-override convention does not apply to it; an implementation **MUST NOT** invent a delimiter-separated `APCORE_EXTENSIONS_ROOTS` encoding.
4. `bindings.pattern` is **NOT** path-typed. It is a glob-dialect pattern (A25, §9.2.3) matched against filenames *within* `bindings.dir` and is never resolved as a path in its own right. It is *pattern*-valued instead, and §9.2.3 declares that set the same way this section declares this one. `id_map.overrides` holds the path of an ID map file (§2.2); the module-ID overrides live inside that file.
5. **An empty string is not a path.** When a path-typed key resolves to `""` — most commonly because an `APCORE_*` variable is *set but empty*, which §9.2 still treats as an override — implementations **MUST NOT** use it as a directory. The empty value **MUST** be discarded and resolution **MUST** fall through to the next tier, exactly as if the variable had been unset. An implementation **MAY** log a warning naming the key.

    Rationale: `export APCORE_ACL_ROOT=` and a variable inherited empty from a container spec are both "set", so without this rule an empty string would replace a directory the configuration file declared and then resolve, relative to the working directory, to the working directory itself — a legal path, but never the one an operator meant.

**Why the set is declared rather than inferred.** A consumer that forwards apcore configuration across a process boundary — a CLI spawning a worker, a supervisor building a container environment — has to know which `APCORE_*` variables carry paths, because a relative path that crosses a boundary where the working directory changes silently re-roots. With no declared set, each such consumer maintains its own by hand and drifts from the others; the marker moves that answer to the one place that already defines the key surface.

**What this section does not decide.** It declares *which* keys carry paths. It does **not** define what a *relative* value in one of them is resolved against; that is §9.2.2's subject.

#### 9.2.2 Path Resolution Base {#922-path-resolution-base}

Every `Config` **MUST** capture one absolute project root at construction or load. Implementations **MUST** expose it through a public, readable accessor.

| How the configuration was selected | Project root |
|---|---|
| An explicit path passed to the loader, or `$APCORE_CONFIG_FILE` (discovery tier 1) | The directory of the selected file entry, including when it has the same path as a user-level configuration |
| A project-local configuration (discovery tiers 2–5) | The directory of the selected file entry |
| A user-level configuration (discovery tiers 6–7) | The process working directory at load |
| No file found, defaults, or an in-memory mapping | The process working directory at load or construction |

A configuration-file symlink **MUST** use the directory containing the selected entry as its base. Implementations **MUST** keep the captured root for the lifetime of that `Config`, including when reloading its source. Subsequent changes to the process working directory **MUST NOT** change the root or the meaning of a relative path in that configuration.

1. Resolve value precedence first. Every relative path-typed value declared in §9.2.1 **MUST** be interpreted against the captured project root. This covers values supplied through the file, environment, API, defaults, and both supported forms of `extensions.roots` entries.
2. Implementations **MUST** use an absolute path-typed value as supplied. Resolving a relative path **MUST** preserve the filesystem meaning of its path segments, including `..` after a symbolic link. A missing value continues to use the precedence and fallback rules of its key, and an empty value follows §9.2.1.
3. All consumers **MUST** use this rule, including filesystem checks during configuration validation. An implementation **MAY** resolve a path on read using the captured root, so the stored configuration can retain its original spelling. Implementations **SHOULD** expose the same resolver to callers handling values from a `Config`.
4. This rule applies to values supplied by a `Config`. The contract of each consumer governs an explicit path argument passed directly to that consumer.

`conformance/fixtures/config_project_root.json` covers discovery tiers, explicit loading, path sources, and consumer behavior. See [Config Bus](https://apcore.apstack.org/features/config-bus/#project-root-and-relative-paths) for the SDK accessors.

**Interaction with `include:` composition.** If [the proposed `include:` RFC](https://apcore.apstack.org/spec/rfc-config-include/) is adopted, paths supplied by its merged configuration use this same project root.

#### 9.2.3 Pattern-Valued Values {#923-pattern-valued-values}

A **pattern-valued** value is a string that is *matched against a name* rather than used
literally: a filename, a field name, an event type, a module ID. Every pattern-valued value
names the algorithm that matches it. Host-language matchers — `pathlib.Path.glob`,
`fnmatch`, the `glob` crate, `RegExp`, the `regex` crate — implement dialects that disagree
with one another, so a value typed only as "glob" or "pattern" would have a different
contract in each implementation. Naming an algorithm at every point of use, and closing the
set of pattern-valued values, is what makes the contract portable, exactly as §9.2.1 does
for path-typed keys.

**Three dialects exist, and no fourth.** Each pattern-valued property in the canonical
schemas carries an `"x-apcore-pattern"` marker naming its dialect, the same way §9.2.1's
path-typed keys carry `"x-apcore-path"`.

| Marker | Algorithm | Used for |
|---|---|---|
| `"glob"` | **A25** `match_glob` (below) | filenames, field names, event types, `path_filter` |
| `"regex"` | the host language's regular-expression engine, constrained by requirement 6 | field **values** |
| `"module-id"` | **A08** `match_pattern` (§6.2) | ACL rule patterns, `match_modules` |

##### The closed set {#the-closed-set}

A value not in this table is not pattern-valued. Adding one **MUST** add its row here and
its `x-apcore-pattern` marker in the same change; a pattern-valued key without a marker is
a specification defect, not an implicit exclusion.

| Value | Marker | Matched against | Case |
|---|---|---|---|
| `bindings.pattern` (§5.12.6) | glob (**A25**) | the **filename** of each entry directly in `bindings.dir` — never the path, never recursively | sensitive |
| `obs.redaction.sensitive_keys[]` — entries containing `*` or `?` (§10.6.1) | glob (**A25**) | the field name | **insensitive** |
| `obs.redaction.regex_patterns[]` (§10.6.1) | **regex** | the field **value**, when it is a string — other values are never converted to a string to be tested | **insensitive** |
| `include_events[]`, `exclude_events[]`, `event_pattern` (§9.16) | glob (**A25**) | the event type | sensitive |
| `system.control.reload_module` → `path_filter` (§6.7) | glob (**A25**) | the module ID | sensitive |
| ACL `callers[]` / `targets[]` (§6.2) | module-id (**A08**) | the module ID | sensitive |
| pipeline / middleware `match_modules[]` (§5.16) | module-id (**A08**) | the module ID | sensitive |
| `extensions.ignore_patterns[]` (§3.5) | glob (**A25**) | the **entry name** — one path segment, never the path | sensitive |

`obs.redaction.sensitive_keys` entries containing neither `*` nor `?` are **not** patterns
at all; they are substrings, matched by the separate rule in §10.6.1.

A value joins this table when an implementation consumes it, and its dialect is assigned in
the same change. Assigning a dialect to a key that nothing reads would declare a contract
nothing could be measured against.

`extensions.ignore_patterns` matches a narrow surface on purpose. A04 step 3a says *entry
name*, so a pattern is matched against **one path segment** — `node_modules`,
`fixtures.py` — and never against a path. `*` therefore cannot cross a directory boundary,
because there is no boundary in the value being matched. Matching is **case-sensitive**,
unlike `sensitive_keys`: these are filenames, and a protocol that folded them would make a
configuration behave differently on a case-insensitive filesystem than on the
case-sensitive one it was written against.

##### Algorithm A25 — `match_glob` {#algorithm-a25-match_glob}

```text
Algorithm: match_glob(pattern, value)

Input:
  pattern — a pattern-valued string
  value   — the name to test

Output:
  matched — boolean

Metacharacters — exactly two, and no others:
  *  matches zero or more characters, including "." and "/"
  ?  matches exactly one character

Every other character is a literal, INCLUDING  [  ]  {  }  \  !  ^  -
There is no escape character: to match a literal "*" or "?" is not expressible,
and that is deliberate (see requirement 4).

Steps:
  1. Split pattern on "*" into segments s[0..n-1].
     A pattern with no "*" yields exactly one segment.
  2. If n == 1:
       → Return match_exact(s[0], value)          # no "*": whole value must match
  3. If NOT match_prefix(s[0], value) → Return false
     pos ← len(s[0])
  4. For i in 1 .. n-2:                            # the interior segments
       found ← the LEFTMOST index j >= pos with match_exact(s[i], value[j : j+len(s[i])])
       If no such j → Return false
       pos ← found + len(s[i])
  5. last ← s[n-1]
     If last is empty → Return true                # pattern ended with "*"
     If len(value) - pos < len(last) → Return false
     → Return match_exact(last, value[len(value)-len(last) :])
  6. where:
       match_exact(seg, text)  ≡ len(seg) == len(text) AND match_prefix(seg, text)
       match_prefix(seg, text) ≡ len(text) >= len(seg) AND
                                 for every k in 0..len(seg)-1:
                                     seg[k] == "?"  OR  seg[k] == text[k]

Complexity: O(m x n), m = len(pattern), n = len(value)
```

Step 4 is **leftmost-first, non-backtracking**, which is the same greedy strategy A08
already specifies. It is stated as an algorithm rather than as a syntax because three
implementations converge only when the *procedure* is fixed: two matchers can both claim
"`*` and `?`" and still disagree on `a*a` against `aaa`.

##### Requirements {#requirements}

1. Implementations **MUST** match every glob-dialect value in the table above with A25.
   An implementation **MUST NOT** delegate to a host-library matcher whose dialect differs
   from A25 — `fnmatch`, `pathlib.Path.glob`, the `glob` crate and a translated `RegExp`
   all differ from it and from each other.
2. **Every string is a valid pattern.** A25 has no parse phase and no error return. An
   implementation **MUST NOT** reject, warn about, or skip a pattern-valued value on
   syntactic grounds; `a[b`, `{x,y}` and `**` are patterns whose bracket, brace and second
   star are literals. Rationale: a matcher that raises on an unbalanced `[` would refuse a
   control-plane request that a conforming matcher serves.
3. **Case sensitivity is a property of the surface, not of the algorithm.** A25 itself
   compares characters exactly. A surface marked *insensitive* in the table above
   **MUST** apply the same case fold to **both** the pattern and the value before calling
   A25. Folding only one side is a silent bypass: it makes a pattern spelled
   `"*Token*"` match nothing while `"*token*"` matches, with no diagnostic, on a
   redaction surface.
4. **`[`, `]`, `{`, `}` and `\` are literals.** Character classes are the construct the
   host libraries disagree about most — `[!x]` versus `[^x]` negation, POSIX classes,
   ranges — and they are the construct no real value in the table above needs. Excluding
   them removes the disagreement rather than adjudicating it. The cost is stated plainly:
   a literal `*` or `?` in a name cannot be matched exactly. No value in the table has an
   alphabet that contains either character.
5. **A25 is not A08, and the two surfaces do not overlap.** A08 (§6.2) matches ACL rule
   patterns and `match_modules` against module IDs; A25 matches everything else in the
   table. A08 treats `?` as a literal, and since a module ID (§2.7) cannot contain `?`, an
   ACL pattern containing one matches nothing; §6.2.2 requires such a pattern to be
   reported. Rationale: making `?` a wildcard in A08 would turn a dead `allow` rule live,
   widening authorization without any change to the ACL file.
6. **Regex-dialect values.**
   a. Matching is an **unanchored search**: a value matches when the pattern matches
      *anywhere* within it. An operator wanting a whole-value match writes `^…$`.
   b. Matching is **case-insensitive**.
   c. **Portable subset.** A pattern **SHOULD** be expressible without lookaround,
      backreferences, or inline flag groups (`(?i)`). Those three are exactly where the
      engines disagree: the Rust `regex` crate refuses lookaround and backreferences by
      design, to keep matching linear in the input, and JavaScript rejects `(?i)`. A
      pattern outside the subset is **not portable**, and a configuration that relies on
      one is not conformant across SDKs.
   d. **A pattern that does not compile MUST NOT be discarded in silence.** The
      implementation **MUST** emit a diagnostic naming the pattern and the engine's
      error, once per configuration load, and `validate_config()` (A12, §9.3) **MUST**
      report it as a validation error. Rationale: a skipped pattern is indistinguishable
      from a rule that is working, and on a redaction surface the consequence is
      plaintext credentials in a log.

##### What this section does not change {#what-this-section-does-not-change}

This section fixes the matching *language*, not the *policy*. It sets no default value,
changes no key's meaning, and adds no pattern to any surface; each value's semantics are
defined by the section its row cites.

#### 9.2.4 Deprecated Configuration Keys {#924-deprecated-configuration-keys}

The keys below are declared in the canonical schemas, validated, accepted under
`_config.strict`, and environment-overridable — and no implementation reads them, so
setting one has no effect. They are deprecated and will be removed. This table is the
authoritative list.

| Key | Declared | Migrate to | Removed |
|---|---|---|---|
| `acl.default_effect` | §9.1.1 | The ACL file's `default_effect` (§6.1). An ACL's default effect comes from the ACL file (§9.1.3 requirement 3) | Not before v2.0 |
| `acl.audit.enabled` | §9.1 | The ACL file's `audit.enabled` (§6.3.2, §9.2.4.1) | Not before v2.0 |
| `acl.audit.include_denied` | §9.1 | The ACL file's `audit.include_denied` (§6.3.2, §9.2.4.1) | Not before v2.0 |
| `acl.audit.log_level` | §9.1 | The ACL file's `audit.log_level` (§6.3.2, §9.2.4.1) | Not before v2.0 |
| `logging.level` | §9.1 | No replacement key (D-67). apcore does not own the host's logging policy — see below | Not before v2.0 |
| `logging.format` | §9.1 | No replacement key (D-67) — as above | Not before v2.0 |
| `observability.metrics.enabled` | §9.1.1 | No replacement key. Metrics come from a `MetricsCollector` supplied to the API | Not before v2.0 |
| `observability.metrics.exporter` | §9.1.1 | No replacement key. There is no metrics-exporter abstraction; a `MetricsCollector` is supplied as a constructor argument | Not before v2.0 |
| `middleware.disabled` | §9.1 | No replacement key. Remove a registered middleware with `remove()`, or a pipeline step with `pipeline.remove` (§5.16.1). The built-in middleware it names are not installed (§11.4) (D-137) | Not before v2.0 |
| `extensions.auto_discover` | §9.1 | No replacement key. Discovery runs when `discover()` is called; the key is read only by §9.3's semantic-validation warning (D-150) | Not before v2.0 |

**Requirements:**

1. When a **loaded configuration document declares** any key in the table above,
   implementations **MUST** emit a deprecation warning naming every such key present.
   The table is the whole list: a key not in it **MUST NOT** produce this warning.
   Emit the warning **once per configuration load**. Each load evaluates the condition independently.
2. The warning **MUST** be driven by the *declared* document, not the merged view. Every one
   of these keys has a default. Checking the declared document keeps the warning specific to
   configurations that actually set a deprecated key.
3. Deprecation does not change behaviour. The keys parse, validate, appear in `get()`, and
   remain accepted under `_config.strict`. Nothing may start rejecting them in the 1.x line.
4. Removal is **not before v2.0**, and not before the two-minor window §13.2 requires and
   §13.4 restates for `remove_field`. Until then a configuration that sets them stays valid.

**Why a warning and not a deletion.** Every key in the table is accepted under
`_config.strict: true`. Deleting a declared key turns a currently-valid strict configuration
into a rejected one, which is the migration §13.2 exists to schedule.

**`logging.level` and `logging.format` are withdrawn with no replacement key** (D-67). The
reason is a boundary rather than an implementation cost: apcore does not own the host's
logging policy. Wiring the keys would require either threading the two values through
`Context` — the object every `Context.logger()` call builds a logger from, which carries no
reference to a `Config` — or a process-global logger configuration. A global would end the
isolation apcore has between two `APCore` instances in one process, since every
`Context.logger()` returns a fresh instance.

**Controlling apcore's log output.** apcore's `ContextLogger` **does not route through the
host's logging framework**: it writes structured lines directly to standard error
(`sys.stderr` in Python, `console.error` in TypeScript, a stderr writer in Rust), so
configuring the host language's logging API has no effect on apcore's output. The supported
path is the API argument: construct a `ContextLogger` with the level, format and sink you
want and hand it to the observer that emits — `LoggingObserver(logger=…)` from
`apcore-kit/ops` in Python and TypeScript, or `LoggingObserver::new(logger)` in Rust, whose
precedence (the supplied logger, else a default) is the §9.1.3 requirement 2 contract.

!!! warning "`Context.logger()` is deprecated, and is not the answer to this"
    The path above covers the observer. It does **not** cover `Context.logger()`, which
    constructs a default logger per access — output always stderr, `info`, JSON, in every SDK.
    Withdrawing `logging.*` makes §9.1.3's rule hold, because the keys stop naming a mechanism
    they cannot reach; it does not hand the host control of *that* path.

    **It is not given one.** `Context.logger()` is deprecated and is removed at v2.0. Module
    code SHOULD log through the host application's own logger, which is the same boundary
    D-67 draws: level, format, sink, sampling and per-instance policy stay with the host.
    `LoggingObserver` is **not** the migration target — it emits apcore's execution
    events, a different facility, and moving ad-hoc logging onto it would change record shape
    and volume.

##### 9.2.4.1 The ACL file's `audit:` block {#9241-the-acl-files-audit-block}

`https://github.com/apstack/apcore-kit/blob/main/schemas/acl-config.schema.json` declares an `audit` block at the root of an **ACL policy
file**, with the same meaning as the deprecated `acl.audit.*` keys above. **The ACL file's
block is the declaration that is read** (§6.3.2, decision D-66). `acl.audit.*` in
`apcore.yaml` stays in §9.2.4's table with the ACL file's block named as its migration
target, and is deleted at v2.0.

Rationale: the ACL loader already parses the document the block lives in, so the setting is
read where it is written; reading `acl.audit.*` instead would require the `apcore.yaml`
loader to reach into ACL construction.

5. An ACL file carrying a root-level `audit` block **MUST NOT** produce a deprecation
   warning: the block has a delivery contract and is read (§6.3.2). A key that has a
   consumer is not announced as going away, for the same reason §9.2.4 requirement 1 says
   the table is the whole list. The notices that apply to the block are narrower and point
   the other way — §6.3.2 requirement 6's for `include_denied: false`, and requirement 1's
   for a block overridden by a callback.

   §6.3.2 requirement 8 validates the `audit` **subtree** and nothing else. An ACL file is
   not validated against `acl-config.schema.json` as a whole, so every other unrecognised
   root key in an ACL file is ignored. This is not unknown-key closure for ACL files.

### 9.3 Configuration Validation Algorithm {#93-configuration-validation-algorithm}

Implementations **MUST** validate configuration at startup:

```text
Algorithm: validate_config(config)

Input:
  config — Merged configuration object (env + file + defaults)

Output:
  validated_config — Validated configuration, or throw CONFIG_INVALID error

Steps:
  1. For each required field — `version` and `project.name`, the only two keys
     with no canonical default (§9.1):
     If missing from the DECLARED document (before the default table is merged)
       → Throw CONFIG_INVALID with the missing field path
     A key that carries a default in defaults.schema.json is NEVER required;
     checking it after merging defaults is a no-op and MUST NOT be relied on.
  2. Type validation:
     For each field, validate value type conforms to Schema definition
  3. Constraint validation:
     - extensions.root MUST be valid directory path
     - schema.root MUST be valid directory path
     - acl.default_effect MUST be "allow" or "deny"
     - observability.tracing.sampling_rate MUST be in [0.0, 1.0] range
     - extensions.max_depth MUST be in [1, 16] range
  4. Semantic validation:
     - If extensions.auto_discover == true and extensions.root doesn't exist → Warning
     - If schema.strategy == "yaml_only" and schema.root doesn't exist → Error
  5. Return validated_config
```

### 9.4 Config Bus Architecture {#94-config-bus-architecture}

The apcore configuration system serves as a **Config Bus** — shared infrastructure that any package in the apcore ecosystem (or external packages) can register with, without being forced to adopt it.

#### 9.4.1 Design Principles {#941-design-principles}

| Principle | Description |
|-----------|-------------|
| **Bus, not center** | apcore.Config does not own or mandate configuration; it provides registration, loading, validation, and access infrastructure. Packages that never call `register_namespace` are unaffected. |
| **Zero-cost adoption** | Existing `apcore.yaml` files continue to work without modification. Namespace mode activates only when the file contains an `apcore:` top-level key. |
| **Gradual integration** | Projects choose their integration depth: (1) apcore-only, (2) apcore + ecosystem packages, (3) apcore + third-party mount, (4) full unified file. Each level is independently valid. |
| **Cross-language consistency** | All SDK implementations (Python, TypeScript, Rust) **MUST** implement the same namespace registration, loading, and validation semantics defined in this section. |
| **Strict and flexible coexistence** | Strict mode enforces that every namespace is registered; flexible mode (default) passes through unknown namespaces with a warning. Both modes coexist within a single deployment. |

#### 9.4.2 Terminology {#942-terminology}

| Term | Definition |
|------|------------|
| **Namespace** | A top-level key in the unified configuration file (e.g., `apcore`, `apflow`, `apcore-mcp`). Each namespace is owned by exactly one package. |
| **Schema** | A JSON Schema (Draft 2020-12) document that describes the structure, types, defaults, and constraints for a namespace's configuration. |
| **Config Bus** | The `Config` class acting as shared infrastructure: it stores registered namespaces, loads configuration files, applies environment overrides per namespace, validates registered namespaces, and provides unified access. |
| **Mount** | The act of attaching an external configuration source (file or dict) to a namespace in the Config Bus, without requiring a unified configuration file. |
| **Legacy mode** | Backward-compatible behavior where the entire YAML file is treated as the `apcore` namespace. Activated when no `apcore:` top-level key is detected. |
| **Namespace mode** | The file is partitioned by top-level keys, each representing a registered (or unregistered) namespace. Activated when an `apcore:` top-level key is present. |

### 9.5 Namespace Registration {#95-namespace-registration}

#### 9.5.1 Registration API {#951-registration-api}

All SDK implementations **MUST** expose a namespace registration method on the `Config` class (or its language-idiomatic equivalent).

**Canonical signature (pseudocode):**

```text
Config.register_namespace(
    name:        string,                            # MUST — namespace identifier
    schema:      JSONSchema | path | nil,           # MAY  — validation schema
    env_prefix:  string | nil,                      # MAY  — env var prefix (nil = auto-derive from name)
    defaults:    map | nil,                          # MAY  — default values for this namespace
    env_style:   "nested" | "flat" | "auto" | nil,  # MAY  — env var key conversion strategy
    max_depth:   int | nil,                          # MAY  — max nesting depth for env conversion
    env_map:     map<string, string> | nil,          # MAY  — bare env var → config key mapping
)
```

**Parameters:**

| Parameter | Required | Description |
|-----------|----------|-------------|
| `name` | MUST | Namespace identifier. Pattern: `^[a-z][a-z0-9]*(-[a-z0-9]+)*$` (lowercase, hyphens allowed). Examples: `apcore`, `apflow`, `apcore-mcp`, `my-billing`. |
| `schema` | MAY | JSON Schema document (inline object or file path). When provided, the namespace section is validated against this schema during `Config.validate()`. When `nil`, the namespace is registered for isolation and env override only — no structural validation is performed. |
| `env_prefix` | MAY | Uppercase prefix for environment variable overrides (e.g., `APFLOW`). When `nil`, auto-derived from `name` via `name.upper().replace("-", "_")` (e.g., `name="apcore-mcp"` → `env_prefix="APCORE_MCP"`). When an explicit string, used as-is. Must match pattern: `^[A-Z][A-Z0-9]*(_[A-Z0-9]+)*$`. |
| `defaults` | MAY | Default configuration values for this namespace. Merged before file data (lowest priority). |
| `env_style` | MAY | Controls how environment variable suffixes are converted to config keys. `"auto"` (default): matches the suffix against the `defaults` tree structure to determine the correct interpretation — flat keys match flat, nested paths match nested. When `defaults` is `nil`, falls back to `"nested"` behavior. `"nested"`: single `_` → `.` (section separator), double `__` → literal `_` — suitable for purely hierarchical config structures. `"flat"`: no conversion, suffix is lowercased as-is — suitable for purely flat snake_case config keys where `_` is part of the key name, not a hierarchy separator. When `nil`, defaults to `"auto"`. |
| `max_depth` | MAY | Maximum nesting depth for environment variable key conversion. Applies to `"nested"` and `"auto"` styles; ignored for `"flat"`. After reaching `max_depth` levels, remaining `_` characters are preserved as literal underscores instead of being converted to `.` separators. Default: `5`. Example: `A_B_C_D_E_F_G` with `max_depth=5` → `a.b.c.d.e_f_g` (5 segments). |
| `env_map` | MAY | Explicit mapping of bare (unprefixed) environment variable names to config keys within this namespace. Each key is an exact env var name (e.g., `"REDIS_URL"`), each value is the target config key (e.g., `"cache_url"`). Only explicitly listed env vars are captured. Same priority as `env_prefix` overrides. An env var name **MUST NOT** appear in more than one `env_map` (global or namespace) — duplicates raise `CONFIG_ENV_MAP_CONFLICT`. When `nil`, no bare env var mapping is applied. |

**Registration rules:**

1. `register_namespace` **MUST** be callable before `Config.load()`. Implementations **may** also allow registration after load (see §9.5.3).
2. Registering the same namespace name twice **MUST** raise `CONFIG_NAMESPACE_DUPLICATE`.
3. The namespace `apcore` is implicitly registered by the framework itself. Attempting to register `apcore` externally **MUST** raise `CONFIG_NAMESPACE_RESERVED`.
4. The reserved namespace `_config` **MUST NOT** be registerable. It is used for Config Bus meta-configuration (see §9.6.3). Attempting to register it **MUST** raise `CONFIG_NAMESPACE_RESERVED`.
5. Namespace registration is permanent for the process lifetime. There is no `unregister_namespace` API in this version of the specification. This simplifies thread safety and avoids invalidation cascades across Config instances.

#### 9.5.2 Cross-Language Registration Examples {#952-cross-language-registration-examples}

**Python:**

```python
from apcore_kit.config import Config

# Nested style (default) — hierarchical config with _ → . conversion
Config.register_namespace(
    "apflow",
    schema="schemas/apflow.schema.json",
    env_prefix="APFLOW",
    defaults={"api": {"timeout": 30.0}},
)

# Flat style — flat snake_case config, no _ → . conversion
Config.register_namespace(
    "reach",
    env_prefix="REACHFORGE",
    env_style="flat",
    defaults={"devto_api_key": "", "llm_model": "gemini-pro"},
)

# Auto style — mixed flat keys + nested sections, resolved via defaults
Config.register_namespace(
    "myapp",
    env_prefix="MYAPP",
    env_style="auto",
    defaults={"devto_api_key": "", "publish": {"delay": 5, "retry": 3}},
)
```

**TypeScript:**

```typescript
import { Config } from 'apcore-js/config';

// Nested style (default)
Config.registerNamespace({
  name: 'apflow',
  schema: 'schemas/apflow.schema.json',
  envPrefix: 'APFLOW',
  defaults: { api: { timeout: 30.0 } },
});

// Flat style
Config.registerNamespace({
  name: 'reach',
  envPrefix: 'REACHFORGE',
  envStyle: 'flat',
  defaults: { devto_api_key: '', llm_model: 'gemini-pro' },
});

// Auto style
Config.registerNamespace({
  name: 'myapp',
  envPrefix: 'MYAPP',
  envStyle: 'auto',
  defaults: { devto_api_key: '', publish: { delay: 5, retry: 3 } },
});
```

**Rust:**

```rust
use apcore::Config;

// Nested style (default)
Config::register_namespace(NamespaceRegistration {
    name: "apflow",
    schema: Some("schemas/apflow.schema.json".into()),
    env_prefix: Some("APFLOW"),
    defaults: Some(serde_json::json!({"api": {"timeout": 30.0}})),
    env_style: EnvStyle::Nested,
    max_depth: 5,
})?;

// Flat style
Config::register_namespace(NamespaceRegistration {
    name: "reach",
    env_prefix: Some("REACHFORGE"),
    env_style: EnvStyle::Flat,
    defaults: Some(serde_json::json!({"devto_api_key": "", "llm_model": "gemini-pro"})),
    schema: None,
    max_depth: 5,
})?;

// Auto style
Config::register_namespace(NamespaceRegistration {
    name: "myapp",
    env_prefix: Some("MYAPP"),
    env_style: EnvStyle::Auto,
    defaults: Some(serde_json::json!({"devto_api_key": "", "publish": {"delay": 5, "retry": 3}})),
    schema: None,
    max_depth: 5,
})?;
```

**Java:**

```java
import dev.apcore.Config;

Config.registerNamespace(NamespaceRegistration.builder()
    .name("apflow")
    .schema("schemas/apflow.schema.json")
    .envPrefix("APFLOW")
    .defaults(Map.of("api", Map.of("timeout", 30.0)))
    .build());
```

#### 9.5.3 Registration Lifecycle {#953-registration-lifecycle}

**Namespace registration is global (class-level), not per-instance.** The registry of namespaces is shared across all `Config` instances within a process. This matches the real-world pattern: a package registers its namespace once at import time, and any `Config` instance can then load, validate, and serve that namespace's data.

```text
┌──────────────────────────────────────────────────────────────────────────┐
│                      Config Bus Lifecycle                                │
│                                                                          │
│  Phase 1: Registration (global)   Phase 2: Loading       Phase 3: Usage │
│  ──────────────────────────────   ───────────────────    ─────────────── │
│                                                                          │
│  Config.register_namespace(...)   Config.load(path)      config.get(...) │
│  Config.register_namespace(...)   ├─ read global registry config.set(...)│
│  Config.register_namespace(...)   ├─ detect mode         config.mount()  │
│  ...                              ├─ parse YAML          config.reload() │
│                                   ├─ merge defaults      config.bind()   │
│                                   ├─ apply env overrides                 │
│                                   ├─ validate (A12-NS)                   │
│                                   └─ return Config instance              │
└──────────────────────────────────────────────────────────────────────────┘
```

**Config instances are independent.** Each `Config.load()` call returns a new instance with its own data tree and lock. Multiple Config instances may coexist (e.g., in tests), but they all share the same global namespace registry.

**Late registration** (calling `register_namespace` after one or more `Config.load()` calls) is permitted with these constraints:

1. The namespace is added to the global registry immediately.
2. **Already-loaded Config instances are not retroactively modified.** The new namespace takes effect on the next `Config.load()` or `config.reload()` call. This avoids surprising mutations to instances that callers may already be using.
3. If the caller_id needs the new namespace to apply immediately to an existing instance, they **MUST** call `config.reload()` explicitly. The reload will pick up the newly registered namespace, apply its defaults and env overrides, and validate.
4. Late registration **MUST NOT** invalidate previously loaded data in other namespaces.

### 9.6 Unified Configuration File {#96-unified-configuration-file}

#### 9.6.1 Mode Detection Algorithm {#961-mode-detection-algorithm}

When `Config.load(path)` is called, implementations **MUST** detect the file mode:

```text
Algorithm: detect_config_mode(parsed_yaml)

Input:
  parsed_yaml — Top-level mapping from the YAML file

Output:
  mode — "legacy" or "namespace"

Steps:
  1. If parsed_yaml contains a top-level key "apcore":
       → Return "namespace"
  2. Else:
       → Return "legacy"
```

> **Note — Detection rationale:** This algorithm relies on the fact that `apcore` is not a valid top-level key in the legacy §9.1 schema (the legacy schema uses `version`, `extensions`, `schema`, `acl`, `project`, etc. — never `apcore` as a wrapper). A file that contains `apcore:` as a top-level key is unambiguously a namespace-mode file.
>
> **Consequence:** A namespace-mode file that omits the `apcore:` section (e.g., contains only `apflow:` and `apcore-mcp:`) will be misdetected as legacy mode and fail validation. This is by design — the `apcore:` namespace section is **required** in namespace mode because it contains framework-critical fields (`version`, `extensions.root`, etc.). Users who want namespace mode without apcore core configuration should use `apcore:` with minimal required fields, or use the mount mechanism (§9.7) instead.

**Legacy mode** — the entire file is the `apcore` namespace (backward compatible with §9.1):

```yaml
# apcore.yaml — legacy mode (no "apcore:" key)
version: "1.0.0"
extensions:
  root: ./extensions
executor:
  default_timeout: 5000
```

**Namespace mode** — each top-level key is a namespace:

```yaml
# project.yaml — namespace mode ("apcore:" key present)
apcore:
  version: "1.0.0"
  extensions:
    root: ./extensions

apflow:
  api:
    server_url: http://localhost:8000

apcore-mcp:
  transport: streamable-http
  port: 8000
```

#### 9.6.2 Merge Priority (Namespace Mode) {#962-merge-priority-namespace-mode}

For each registered namespace, the merge priority (highest wins) is:

| Priority | Source | Description |
|----------|--------|-------------|
| 1 (Highest) | Environment variables | `{ENV_PREFIX}_{SECTION}_{KEY}` |
| 2 | Configuration file | Namespace section from YAML |
| 3 | Mount data | Data supplied via `config.mount()` |
| 4 (Lowest) | Registered defaults | Defaults from `register_namespace()` |

For the `apcore` namespace, legacy merge rules (§9.2) apply unchanged, using the `APCORE_` prefix.

#### 9.6.3 Config Bus Meta-Configuration {#963-config-bus-meta-configuration}

The reserved `_config` namespace controls Config Bus behavior itself. It **MUST NOT** be registerable by external packages.

```yaml
_config:
  strict: false          # SHOULD, default: false
  allow_unknown: true    # SHOULD, default: true (only relevant when strict: false)
```

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `strict` | boolean | `false` | When `true`: (a) every top-level key (except `_config`) **MUST** correspond to a registered namespace — unknown namespaces cause a `ConfigError`; and (b) every key inside a framework section of the `apcore` namespace **MUST** be declared by `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`, which is `additionalProperties: false` for all of them. See the `reject_unknown_framework_keys` sub-algorithm in §9.10. Clause (b) applies in legacy mode too, where the whole file *is* the `apcore` namespace. |
| `allow_unknown` | boolean | `true` | When `strict` is `false` and `allow_unknown` is `true`, unknown namespace data is stored and accessible via `get()` but not validated. When `allow_unknown` is `false`, unknown namespaces are silently ignored (not stored). |

**Behavior matrix:**

| `strict` | `allow_unknown` | Unknown namespace in YAML | Result |
|-----------|-----------------|---------------------------|--------|
| `true`    | *(ignored)*     | `billing: {db: ...}`      | `ConfigError`: namespace `billing` not registered |
| `false`   | `true`          | `billing: {db: ...}`      | Stored, accessible, WARN logged, not validated |
| `false`   | `false`         | `billing: {db: ...}`      | Silently ignored, not stored |

**Requirements** (D-69):

1. **Namespace mode only.** This field governs *namespaces*, and a legacy
   document has none — its root **is** the `apcore` namespace, so an
   unrecognised top-level key there is a framework key governed by §9.10's walk
   under `strict`. `strict`'s clause (b) says it "applies in legacy mode too";
   clause (a), and this field with it, do not. An implementation **MUST NOT**
   drop a top-level key from a legacy document on the strength of
   `allow_unknown`.

2. **`allow_unknown: false` drops.** When `strict` is false and `allow_unknown`
   is false, an unregistered top-level namespace **MUST NOT** be stored:
   `get()` answers as though the document never carried it. This applies only
   to a configuration that explicitly sets `allow_unknown: false`; the default
   is `true`.

3. **`allow_unknown: true` warns.** The namespace is stored and readable, and
   the implementation **MUST** emit one diagnostic per configuration load naming
   every unregistered namespace it retained, stating that they are not
   validated. The presence of an unregistered namespace in the loaded document triggers the notice.

4. **An absent `_config` takes the defaults.** The matrix describes the default
   pair (`strict: false`, `allow_unknown: true`), so a document that declares an
   unregistered namespace and no `_config` block at all is requirement 3's row.
   Reading an absent block as an exemption would make the documented default
   unreachable.

#### 9.6.4 File Format Examples {#964-file-format-examples}

**Scenario 1 — Pure apcore (legacy, zero migration):**

```yaml
# apcore.yaml — legacy mode (no "apcore:" key)
version: "1.0.0"
extensions:
  root: ./extensions
schema:
  root: ./schemas
acl:
  root: ./acl                 # default_effect is set in the ACL file itself (§6.1)
project:
  name: my-project
```

**Scenario 2 — apcore + ecosystem packages:**

```yaml
# project.yaml
apcore:
  version: "1.0.0"
  extensions:
    root: ./extensions
  schema:
    root: ./schemas
  acl:
    root: ./acl
  project:
    name: my-project

apflow:
  api:
    server_url: http://localhost:8000
    timeout: 30.0
  governance:
    default_policy: auto-downgrade
  durability:
    max_attempts: 3
    backoff_strategy: exponential

apcore-mcp:
  transport: streamable-http
  port: 8000
  auth:
    enabled: true

apcore-a2a:
  name: "My Agent"
  url: http://localhost:9000
  skills:
    - name: data-analysis
      module: executor.analyze

apcore-cli:
  theme: minimal
  output_format: json
```

**Scenario 3 — Third-party project with mount (separate files):**

```yaml
# apcore.yaml — only apcore's own config
apcore:
  version: "1.0.0"
  extensions:
    root: ./extensions
  project:
    name: saas-platform
```

```python
# Third-party project mounts its own config files
config = Config.load("apcore.yaml")
config.mount("billing", from_file="config/billing.yaml")
config.mount("notifications", from_file="config/notifications.yaml")
```

**Scenario 4 — Strict mode for new projects:**

```yaml
# project.yaml
_config:
  strict: true

apcore:
  version: "1.0.0"
  extensions:
    root: ./extensions
  project:
    name: greenfield-app

apflow:
  api:
    server_url: http://localhost:8000

apcore-mcp:
  transport: streamable-http
```

**Scenario 5 — Framework integration (Django, FastAPI):**

```yaml
# project.yaml — framework integration registers its own namespace automatically
apcore:
  version: "1.0.0"
  extensions:
    root: ./extensions
  project:
    name: django-app

django-apcore:
  auto_register_modules: true
  url_prefix: /api/apcore
  middleware:
    enabled: true

fastapi-apcore:
  auto_register_modules: true
  route_prefix: /apcore
  openapi:
    include: true
```

### 9.7 Mount Mechanism {#97-mount-mechanism}

The mount mechanism allows attaching external configuration sources to the Config Bus without requiring a unified configuration file. This is the primary integration path for third-party projects with existing configuration systems.

#### 9.7.1 Mount API {#971-mount-api}

**Canonical signature (pseudocode):**

```text
config.mount(
    namespace:  string,           # MUST — target namespace
    from_file:  path | nil,       # MAY  — load from file
    from_dict:  map  | nil,       # MAY  — load from in-memory dict
)
```

Exactly one of `from_file` or `from_dict` **MUST** be provided.

**Mount rules:**

1. The target namespace **may** or **may not** be previously registered via `register_namespace`.
   - If registered: mount data is merged (file/dict < env overrides), then validated against the registered schema.
   - If not registered: mount data is stored as-is, accessible via `get()`, but not validated. A WARN **SHOULD** be logged.
2. Mounting to a namespace that already has data (from the unified file or a prior mount) **MUST** deep-merge the mount data into the existing data. Mount data has lower priority than file data (see §9.6.2). This means the unified file is the authoritative source when both exist. If the caller_id intends the mounted file to be the authoritative source for a namespace, the namespace section **SHOULD NOT** appear in the unified file.
3. Mounting to the `apcore` namespace is permitted but **SHOULD** log a WARN (it overrides framework configuration).
4. Mounting to `_config` **MUST** raise a `CONFIG_MOUNT_ERROR`.

#### 9.7.2 Cross-Language Mount Examples {#972-cross-language-mount-examples}

**Python:**

```python
config = Config.load("apcore.yaml")

# Mount from file
config.mount("billing", from_file="config/billing.yaml")

# Mount from dict (e.g., loaded by a third-party library)
config.mount("notifications", from_dict={"provider": "ses", "region": "us-east-1"})
```

**TypeScript:**

```typescript
const config = await Config.load('apcore.yaml');

config.mount('billing', { fromFile: 'config/billing.yaml' });
config.mount('notifications', { fromDict: { provider: 'ses', region: 'us-east-1' } });
```

**Rust:**

```rust
let mut config = Config::load("apcore.yaml")?;

config.mount("billing", MountSource::File("config/billing.yaml".into()))?;
config.mount("notifications", MountSource::Dict(serde_json::json!({
    "provider": "ses", "region": "us-east-1"
})))?;
```

**Go:**

```go
cfg, _ := config.Load("apcore.yaml")

cfg.Mount("billing", config.FromFile("config/billing.yaml"))
cfg.Mount("notifications", config.FromDict(map[string]any{
    "provider": "ses", "region": "us-east-1",
}))
```

**Java:**

```java
Config config = Config.load("apcore.yaml");

config.mount("billing", MountSource.fromFile("config/billing.yaml"));
config.mount("notifications", MountSource.fromDict(Map.of(
    "provider", "ses", "region", "us-east-1"
)));
```

#### 9.7.3 Mount vs Unified File Decision Guide {#973-mount-vs-unified-file-decision-guide}

| Criterion | Unified File | Mount |
|-----------|--------------|-------|
| New project, full apcore adoption | Recommended | — |
| Existing project adding apcore | — | Recommended |
| Config managed by external tool (Ansible, Terraform) | — | Recommended |
| Single-file deployment simplicity | Recommended | — |
| Team owns all config schemas | Recommended | — |
| Third-party config with unknown schema | — | Recommended |

Both approaches produce the same namespace tree at runtime. The choice is purely organizational.

### 9.8 Environment Variable Override (Namespace Mode) {#98-environment-variable-override-namespace-mode}

#### 9.8.1 Per-Namespace Env Prefix {#981-per-namespace-env-prefix}

In namespace mode, each registered namespace with an `env_prefix` has its own environment variable scope.

**Naming convention:**

The env variable convention depends on the `env_style` setting of the namespace registration (see §9.5.1). The default style is `"auto"`.

**Nested style** (`env_style = "nested"`) — follows the same rules defined in §9.2:

```text
{ENV_PREFIX}_{SECTION}_{KEY}

Rules:
  1. Prefix is the registered env_prefix (uppercase), followed by _
  2. Single _ → . (section separator), up to max_depth levels
  3. Double __ → literal _ (within key names)
  4. All letters uppercase
  5. After max_depth segments, remaining _ are preserved as literal _

Examples (namespace "apflow", env_prefix "APFLOW", env_style "nested"):
  APFLOW_API_SERVER__URL=http://...    → apflow.api.server_url
  APFLOW_API_TIMEOUT=60                → apflow.api.timeout
  APFLOW_GOVERNANCE_DEFAULT__POLICY=x  → apflow.governance.default_policy

Examples (namespace "apcore-mcp", env_prefix "APCORE_MCP", env_style "nested"):
  APCORE_MCP_TRANSPORT=stdio          → apcore-mcp.transport
  APCORE_MCP_PORT=9000                → apcore-mcp.port

Examples (namespace "apcore", env_prefix "APCORE" — unchanged from §9.2):
  APCORE_EXECUTOR_DEFAULT__TIMEOUT=5000 → apcore.executor.default_timeout
```

**Flat style** (`env_style = "flat"`) — the suffix after the prefix is lowercased without any separator conversion. Underscores in the suffix are preserved as literal underscores in the config key. This is designed for namespaces whose config keys are flat snake_case identifiers (e.g., `devto_api_key`, `llm_model`) rather than hierarchical paths.

```text
{ENV_PREFIX}_{KEY}

Rules:
  1. Prefix is the registered env_prefix (uppercase), followed by _
  2. Suffix is lowercased as-is (no _ → . conversion, no __ escaping needed)
  3. All letters uppercase in the env var

Examples (namespace "reach", env_prefix "REACHFORGE", env_style "flat"):
  REACHFORGE_DEVTO_API_KEY=abc123     → reach.devto_api_key
  REACHFORGE_LLM_MODEL=gemini-pro     → reach.llm_model
  REACHFORGE_PUBLISH_DELAY=5          → reach.publish_delay

Examples (namespace "myapp", env_prefix "MYAPP", env_style "flat"):
  MYAPP_DATABASE_URL=postgres://...    → myapp.database_url
  MYAPP_MAX_RETRIES=3                  → myapp.max_retries
```

**Auto style** (`env_style = "auto"`) — resolves each env var suffix by matching against the registered `defaults` tree structure. This handles namespaces that mix flat snake_case keys with nested sub-sections, without requiring the user to escape underscores.

```text
Algorithm: auto_resolve(suffix, defaults_tree, depth, max_depth)

  1. Try full suffix (lowercased) as a flat key in the current tree level.
     If found → return suffix (flat match).

  2. If depth >= max_depth → return suffix as flat key (depth limit).

  3. For each underscore position in suffix (left to right):
     Split into (prefix, remainder).
     If prefix exists in tree AND is a dict/map:
       Recurse: sub_key ← auto_resolve(remainder, tree[prefix], depth+1, max_depth)
       If sub_key is not nil → return prefix + "." + sub_key

  4. No match found → fall back to nested conversion (with max_depth).

Examples (namespace "reach", env_prefix "REACHFORGE", env_style "auto",
          defaults {"devto_api_key": "", "publish": {"delay": 5, "retry": 3}}):

  REACHFORGE_DEVTO_API_KEY=abc  → "devto_api_key" in defaults? Yes → reach.devto_api_key
  REACHFORGE_PUBLISH_DELAY=5    → "publish_delay" in defaults? No
                                → split "publish" + "delay"
                                → "publish" is dict? Yes → "delay" in it? Yes
                                → reach.publish.delay
  REACHFORGE_PUBLISH_RETRY=3    → same logic → reach.publish.retry
  REACHFORGE_NEW_UNKNOWN=x      → no match in defaults → nested fallback → reach.new.unknown
```

> **When to use each style:** Use `"nested"` when your config is purely hierarchical (e.g., `api.server.url`, `executor.default_timeout`). Use `"flat"` when your config is a flat set of snake_case keys without any nesting (e.g., `devto_api_key`, `llm_model`). Use `"auto"` — the default — when your config mixes flat snake_case keys with nested sub-sections; it is the recommended style for most real-world applications. `"auto"` requires `defaults` to be provided for accurate resolution; keys not found in `defaults` fall back to `"nested"` behavior.

**max_depth** (default: 5) — limits the nesting depth for `"nested"` and `"auto"` styles. After `max_depth` segments are produced, remaining `_` characters are preserved as literal underscores. This prevents excessively deep nesting from long env var names. Ignored for `"flat"` style.

```text
Examples (max_depth=5):
  A_B_C_D_E=1       → a.b.c.d.e          (5 segments — within limit)
  A_B_C_D_E_F_G=1   → a.b.c.d.e_f_g      (5 segments — F_G kept as literal)
  A_B_C_D_E_F_G_H=1 → a.b.c.d.e_f_g_h    (5 segments — F_G_H kept as literal)
```

**Type coercion** follows the same rules as §9.2: `"true"`/`"false"` → boolean, numeric strings → int/float, otherwise string.

> **Note — apflow env var compatibility:** apflow's own convention is a simpler one where dots become single underscores without the double-underscore escape (e.g., `api.server_url` → `APFLOW_API_SERVER_URL`). This works because apflow's config keys do not contain literal underscores. When migrating to the Config Bus, apflow **SHOULD** adopt the §9.2 convention (`APFLOW_API_SERVER__URL`) for consistency, but implementations **may** accept both forms during a transition period by attempting double-underscore parsing first and falling back to the simpler form.

#### 9.8.2 Env Prefix Conflict Prevention {#982-env-prefix-conflict-prevention}

Env prefix conflicts arise when one registered prefix is a string prefix of another, making it ambiguous which namespace owns a given env var. The following rules prevent this:

1. Each `env_prefix` **MUST** be unique across all registered namespaces. Attempting to register a duplicate `env_prefix` **MUST** raise `CONFIG_ENV_PREFIX_CONFLICT`.
2. An `env_prefix` that begins with `APCORE_` — `APCORE_MCP`, `APCORE_OBSERVABILITY`, `APCORE_SYS` — is permitted; a conflict is a duplicate (rule 1), not a shared leading string. Such a prefix and the `apcore` namespace's `APCORE` both match its variables, and implementations resolve that by longest-prefix match (dispatch algorithm below).
3. The exact prefix `APCORE` is reserved for the `apcore` namespace. Attempting to register it for another namespace **MUST** raise `CONFIG_NAMESPACE_RESERVED` (D-146).
4. An environment variable is dispatched to **one** namespace: the one whose prefix is the longest match. An `APCORE_` variable that matches no registered prefix belongs to the `apcore` namespace and is read through §9.2's conversion. Implementations **MUST NOT** write one variable into two namespaces — a variable dispatched to a namespace whose prefix begins with `APCORE_` is not also applied to the `apcore` namespace (D-146).

**Resolving the `APCORE` / `APCORE_MCP` ambiguity:**

A naive prefix scheme would make `APCORE_MCP` (for apcore-mcp) collide with `APCORE_` (for apcore, key path `mcp.*`). The ecosystem convention resolves this by requiring apcore ecosystem packages to use a double-underscore separator between `APCORE` and the sub-package name in their env prefix:

| Package | Namespace | Env Prefix | Why safe |
|---------|-----------|------------|----------|
| apcore | `apcore` | `APCORE` | Base prefix |
| apcore-mcp | `apcore-mcp` | `APCORE_MCP` | Longest-prefix match; no apcore key begins with `mcp.` |
| apcore-a2a | `apcore-a2a` | `APCORE_A2A` | Longest-prefix match; no apcore key begins with `a2a.` |
| apcore-cli | `apcore-cli` | `APCORE_CLI` | Longest-prefix match; no apcore key begins with `cli.` |
| apflow | `apflow` | `APFLOW` | Completely disjoint prefix |
| django-apcore | `django-apcore` | `DJANGO_APCORE` | No `DJANGO` namespace registered — no prefix collision |

`APCORE_MCP_TRANSPORT` begins with both `APCORE_` and `APCORE_MCP_`. Among registered prefixes the longer one wins, so the variable is dispatched to `apcore-mcp` as `transport`. Read through §9.2's conversion instead, the same variable names `mcp.transport`, which is no apcore key. A package prefix of the form `APCORE_<X>` is therefore safe exactly when no apcore key begins with `<x>.`.

However, this convention introduces complexity. Implementations **MUST** use **longest-prefix-match** when dispatching env vars to namespaces:

```text
Algorithm: dispatch_env_var(env_key, registered_prefixes)

Input:
  env_key             — Environment variable name (e.g., "APCORE_MCP_TRANSPORT")
  registered_prefixes — List of (env_prefix + "_", namespace_name) tuples,
                        sorted by prefix length descending

Output:
  (namespace_name, suffix) or nil

Steps:
  1. For each (prefix, ns_name) in registered_prefixes (longest first):
       If env_key starts with prefix:
         → Return (ns_name, env_key[len(prefix):])
  2. If env_key starts with "APCORE_":
       → Return ("apcore", env_key[len("APCORE_"):])   # §9.2 conversion applies
  3. Return nil (env var does not match any namespace)

Each env_key is dispatched once; the result names the only namespace it is written to (rule 4).
```

#### 9.8.3 Env Override Application Algorithm {#983-env-override-application-algorithm}

```text
Algorithm: apply_namespace_env_overrides(config_data, registered_namespaces)

Input:
  config_data           — Merged configuration tree (all namespaces)
  registered_namespaces — Map of namespace name → registration info

Output:
  config_data with env overrides applied per namespace

Steps:
  0. Build prefix table (with auto-derive):
       registered_prefixes ← []
       For each (name, registration) in registered_namespaces:
         prefix ← registration.env_prefix
         If prefix is nil:
           prefix ← name.upper().replace("-", "_")     # auto-derive
         registered_prefixes.append((prefix + "_", name, registration))
       Sort registered_prefixes by prefix length descending (longest first)

  1. Build env_map lookup (global + per-namespace):
       global_env_map ← Config._global_env_map           # from Config.env_map()
       ns_env_maps ← {}                                   # env_var → (ns_name, config_key)
       For each (name, registration) in registered_namespaces:
         If registration.env_map is not nil:
           For each (env_var, config_key) in registration.env_map:
             ns_env_maps[env_var] ← (name, config_key)

  2. For each (env_key, env_value) in environment variables:
       coerced ← coerce_env_value(env_value)

       # 2a. Check global env_map (bare env var → top-level key)
       If env_key in global_env_map:
         config_data[global_env_map[env_key]] ← coerced
         continue

       # 2b. Check namespace env_map (bare env var → namespace key)
       If env_key in ns_env_maps:
         (ns_name, config_key) ← ns_env_maps[env_key]
         set config_data[ns_name][config_key] ← coerced
         continue

       # 2c. Prefix-based dispatch (dispatch_env_var, §9.8.2)
       match ← dispatch_env_var(env_key, registered_prefixes)
       If match is nil → skip
       (ns_name, suffix, registration) ← match
       max_depth ← registration.max_depth or 5
       If registration.env_style == "flat":
         key ← lowercase(suffix)
         set config_data[ns_name][key] ← coerced
       Else if registration.env_style == "auto":
         key ← auto_resolve(suffix, registration.defaults, 0, max_depth)
         set config_data[ns_name] via key (flat or nested depending on resolution)
       Else:  # "nested"
         dot_path ← convert suffix (single _ → ., double __ → _), lowercase,
                     stopping at max_depth segments
         set config_data[ns_name][dot_path] ← coerced (nested via set_nested)

  3. Return config_data
```

### 9.9 Namespace-Aware Access API {#99-namespace-aware-access-api}

#### 9.9.1 Unified Access {#991-unified-access}

In namespace mode, `get()` and `set()` use dot-paths where the first segment is the namespace:

```text
config.get("apcore.executor.default_timeout")   → 30000
config.get("apflow.api.timeout")                 → 30.0
config.get("apcore-mcp.transport")               → "streamable-http"
config.get("billing.db.host")                    → "localhost"
```

In legacy mode, `get()` behaves as before (no namespace prefix):

```text
config.get("executor.default_timeout")           → 30000
```

**Implementations MUST NOT break legacy mode access patterns.** When the config is in legacy mode, `get("executor.default_timeout")` **MUST** continue to work without requiring an `apcore.` prefix.

**Dot-path namespace resolution algorithm:**

Because namespace names may contain hyphens (e.g., `apcore-mcp`), implementations **MUST NOT** naively split on the first `.` to extract the namespace. Instead:

```text
Algorithm: resolve_namespace_path(dot_path, mode, known_namespaces)

Input:
  dot_path         — Full dot-path string (e.g., "apcore-mcp.transport")
  mode             — "legacy" or "namespace"
  known_namespaces — Set of registered + loaded namespace names

Output:
  (namespace, remainder) or (nil, dot_path) for legacy mode

Steps:
  1. If mode == "legacy":
       → Return (nil, dot_path)   // entire path is within apcore namespace

  2. Extract candidate ← substring before the first "."
     remainder ← substring after the first "."
     // candidate = "apcore-mcp", remainder = "transport"
     // Hyphens are legal in namespace names but NOT in config key segments,
     // so this split is unambiguous.

  3. If candidate is in known_namespaces:
       → Return (candidate, remainder)

  4. Else:
       → Return (candidate, remainder)
       // Unknown namespace — behavior depends on strict/allow_unknown settings.
       // The get() method should look up candidate as a top-level key in the
       // config data tree; if absent, return the provided default.
```

> **Why this is unambiguous:** Namespace names allow hyphens (`^[a-z][a-z0-9]*(-[a-z0-9]+)*$`) but the §9.1 config keys within a namespace use underscores, not hyphens (e.g., `default_timeout`, `max_depth`). The first `.` is always the boundary between namespace and config path. A dot-path like `apcore-mcp.transport` can only mean namespace `apcore-mcp`, key `transport` — never namespace `apcore`, key `mcp.transport` (because `apcore` in namespace mode would require `apcore.mcp.transport`).

#### 9.9.2 Namespace Accessor {#992-namespace-accessor}

Implementations **SHOULD** provide a convenience method to retrieve the entire configuration subtree for a namespace:

```text
config.namespace("apflow")
→ {"api": {"server_url": "...", "timeout": 30.0}, "governance": {...}}
```

This returns a deep copy. Mutations to the returned object **MUST NOT** affect the Config Bus.

#### 9.9.3 Typed Access {#993-typed-access}

Implementations **SHOULD** provide typed access methods appropriate to the language:

**Statically typed languages (Rust, Go, Java, TypeScript):**

```text
config.bind<T>("apflow")  → T    // Deserialize namespace into typed struct
```

**Python:**

```python
# Option A: runtime type check
timeout: float = config.get_typed("apflow.api.timeout", float)

# Option B: Pydantic / dataclass binding (Pydantic as optional dependency)
settings: ApflowSettings = config.bind("apflow", ApflowSettings)
```

**Binding rules:**

1. `bind()` deserializes the namespace subtree into the target type.
2. If the namespace has a registered JSON Schema, validation **SHOULD** have already occurred at load time. `bind()` performs structural deserialization only — it **SHOULD NOT** re-validate.
3. If deserialization fails (missing fields, type mismatch), `bind()` **MUST** raise a `ConfigError` with a clear message indicating the namespace and the failing field.
4. The model type used in `bind()` is owned by the downstream package, not by apcore. apcore provides the mechanism, not the types.

#### 9.9.4 Registered Namespace Introspection {#994-registered-namespace-introspection}

Implementations **SHOULD** expose a method to list registered namespaces:

```text
Config.registered_namespaces()
→ [
    {name: "apcore",     env_prefix: "APCORE",      has_schema: true},
    {name: "apflow",     env_prefix: "APFLOW",      has_schema: true},
    {name: "apcore-mcp", env_prefix: "APCORE_MCP", has_schema: true},
    {name: "billing",    env_prefix: "BILLING",      has_schema: false},
  ]
```

This is useful for diagnostic tools, CLI introspection, and IDE plugins.

#### 9.9.5 Reserved Namespace Query {#995-reserved-namespace-query}

§9.5.1 (rules 3 and 4) defines a set of namespace names that are reserved by the framework and **MUST NOT** be registered by external callers (`apcore` is owned by the framework itself; `_config` is used for Config Bus meta-configuration per §9.6.3).

Implementations **MUST** expose a public, read-only query API returning the set of reserved top-level namespace names.

**Canonical signature (pseudocode):**

```text
Config.reserved_namespaces()
→ frozen_set<string>   # MUST be immutable from the caller's perspective
```

**Requirements:**

1. The returned set **MUST** include at minimum `apcore` and `_config`.
2. The returned set **MUST** be the same set used by `register_namespace` to enforce `CONFIG_NAMESPACE_RESERVED` (single source of truth — implementations **MUST NOT** maintain two separate lists).
3. The returned set **MUST** be immutable from the caller's perspective. Languages without immutable set types **MUST** return a defensive copy or a read-only view.
4. The API **MUST** be callable without instantiating `Config` (class-level or module-level access) — diagnostic tools may query reserved names before any config file is loaded.
5. The method name follows language idiom (snake_case for Python/Rust, camelCase getter or method for TypeScript). Concrete names are non-normative; semantics are normative.

**Cross-language examples:**

=== "Python"
    ```python
    from apcore_kit.config import Config

    # Class-level query — no Config instance needed
    reserved = Config.reserved_namespaces()
    assert "apcore" in reserved
    assert "_config" in reserved

    # Pre-validate user input before register_namespace
    def register_user_namespace(name: str) -> None:
        if name in Config.reserved_namespaces():
            raise ValueError(
                f"Namespace '{name}' is reserved by the apcore framework. "
                f"Pick a different name (e.g., 'my-{name}')."
            )
        Config.register_namespace(name)
    ```

=== "TypeScript"
    ```typescript
    import { Config } from 'apcore-js/config';

    // Static getter — no Config instance needed
    const reserved: ReadonlySet<string> = Config.reservedNamespaces;
    console.assert(reserved.has('apcore'));
    console.assert(reserved.has('_config'));

    // Pre-validate user input before registerNamespace
    function registerUserNamespace(name: string): void {
      if (Config.reservedNamespaces.has(name)) {
        throw new Error(
          `Namespace '${name}' is reserved by the apcore framework. ` +
          `Pick a different name (e.g., 'my-${name}').`,
        );
      }
      Config.registerNamespace(name);
    }
    ```

=== "Rust"
    ```rust
    use apcore::Config;

    // Module-level query — no Config instance needed.
    // Returned as `&'static [&'static str]` (idiomatic Rust for a small,
    // compile-time-known reserved set; inherently immutable, zero runtime
    // initialisation cost).
    let reserved: &'static [&'static str] = Config::reserved_namespaces();
    assert!(reserved.contains(&"apcore"));
    assert!(reserved.contains(&"_config"));

    // Pre-validate user input before register_namespace.
    fn register_user_namespace(name: &str) -> Result<(), String> {
        if Config::reserved_namespaces().iter().any(|&s| s == name) {
            return Err(format!(
                "Namespace '{}' is reserved by the apcore framework. \
                 Pick a different name (e.g., 'my-{}').",
                name, name,
            ));
        }
        // Real call site: Config::register_namespace takes a NamespaceRegistration
        // struct and returns Result<(), ModuleError>. Omitted here for brevity;
        // see §9.5.1.
        Ok(())
    }
    ```

**Intended audience:** This API is for third-party consumers (custom CLIs, framework integrations, application code) that accept user-supplied namespace names. Official downstream packages in the apcore ecosystem (`apcore-cli-*`, `apcore-mcp-*`, `apcore-toolkit-*`) do not call `Config.set()` or `register_namespace()` with user input and therefore do not need to consume this API.

### 9.10 Validation Algorithm (Namespace-Aware A12-NS) {#910-validation-algorithm-namespace-aware-a12-ns}

Algorithm A12 (§9.3) is extended for namespace mode:

```text
Algorithm: validate_config_ns(config_data, mode, registered_namespaces, meta_config)

Input:
  config_data           — Full configuration tree
  mode                  — "legacy" or "namespace"
  registered_namespaces — Map of namespace name → registration info
  meta_config           — Parsed _config section (strict, allow_unknown)

Output:
  validated config, or throw CONFIG_INVALID error

Steps:
  1. If mode == "legacy":
       → Run original A12 algorithm on config_data (unchanged behavior)
       → Run reject_unknown_framework_keys(config_data, meta_config)
       → Return

  2. Validate the "apcore" namespace:
       apcore_data ← config_data["apcore"]
       Run original A12 algorithm on apcore_data
       Run reject_unknown_framework_keys(apcore_data, meta_config)

  3. For each top-level key (ns_name) in config_data:
       If ns_name == "_config" → skip (meta-configuration)
       If ns_name == "apcore" → skip (already validated in step 2)

       a. If ns_name is in registered_namespaces:
            registration ← registered_namespaces[ns_name]
            If registration.schema is not nil:
              Validate config_data[ns_name] against registration.schema
              Collect errors with namespace prefix: "{ns_name}: {error}"

       b. Else (unknown namespace):
            If meta_config.strict == true:
              Error: "Unknown namespace '{ns_name}' (strict mode enabled)"
            Else if meta_config.allow_unknown == true:
              Log WARN: "Namespace '{ns_name}' is not registered; data stored but not validated"
            Else:
              Remove config_data[ns_name] from the tree (silently ignore)

  4. If any errors collected → throw CONFIG_INVALID with all errors
  5. Return validated config_data
```

```text
Sub-algorithm: reject_unknown_framework_keys(apcore_data, meta_config)

Steps:
  1. If meta_config.strict != true:
       → Return (the key is retained and readable; see below)

  2. declared ← union of the canonical config schemas, as a set of full
     dot-paths (see below). Every object in those schemas is
     `additionalProperties: false`, at EVERY level — not only at the section
     root — so the walk is recursive:

     walk(data, prefix):
       For each (key, value) in data:
         path ← prefix + "." + key
         If path is not a declared prefix of any entry in `declared`:
           Collect error: "Unknown key '{path}' (strict mode enabled)"
           Continue          (do not descend into an undeclared subtree)
         If value is an object AND path names a declared CONTAINER:
           walk(value, path)
         (a declared leaf ends the walk whatever its value is; a declared
          container holding a non-object is a type error Algorithm A12's
          constraint table owns, not an undeclared key)

     For each framework section in declared:
       walk(apcore_data[section], section)

  3. If any errors collected → throw CONFIG_INVALID with ALL of them
```

**Unknown keys inside the `apcore` namespace.** Every framework section in
`https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json` is `additionalProperties: false`. That
closedness is enforced **only** under `_config.strict: true`.

!!! warning "The walk is recursive"
    `additionalProperties: false` holds at every level of those schemas, not
    just at the section root — `observability.tracing`, `acl.audit`,
    `validation.binding` and `obs.redaction` are each closed in their own right.
    A walk that iterated only `apcore_data[section]`'s direct children would
    leave strict mode blind exactly where a typo is hardest to spot:
    `observability.tracing.sampling_rat` would pass (its parent `tracing` is
    declared) while the canonical schema rejects it, and the misspelled sampling
    rate would silently fall back to its default.

- **Default (`strict: false`).** An unknown key inside a framework section
  **MUST** be retained and readable through `get()`. Implementations **MUST NOT**
  silently discard it. This is a cross-language requirement: an SDK that models a
  section as a typed record still has to keep what the record does not model,
  because "the operator wrote it and it vanished" is indistinguishable from "the
  operator never wrote it".
- **`strict: true`.** The key **MUST** cause `CONFIG_INVALID`, and the error
  **MUST** enumerate every offending key rather than failing on the first, so one
  restart is enough to see the whole problem.

`allow_unknown` does **not** apply here. It is defined in §9.6.3 for unknown
top-level *namespaces*, and stretching one field across two granularities would
make its meaning depend on where it is read.

**The declared surface is the union of the canonical schemas, not one file.**
`https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json` is the root, but sections that own a separate
file declare their keys there — `$defs/SysModulesConfig` stops at `enabled` while
`https://github.com/apstack/apcore-kit/blob/main/schemas/sys-modules.schema.json` declares `control.*`, `error_history.*` and
`events.*` under §9.15.3. Implementations **MUST** derive the surface from the
same set `conformance/generate_config_key_governance.py` reads, which is the
authoritative list and is pinned by `conformance/fixtures/config_key_governance.json`.

Taking the root file alone would reject `sys_modules.events.enabled` — a documented
key that every SDK's constraint table validates.

!!! note "Why `strict` and not a warning"
    `strict` already means "every top-level key must correspond to a registered
    namespace" (§9.6.3). Extending it to the keys *inside* the framework namespace
    is the same promise one level down, for operators who have already asked for it.
    A key with no declaration is either a typo — in which case the operator is
    looking at a default they believe they overrode — or dead configuration. Both
    are worth a startup failure to someone who opted into strictness, and neither
    is worth one to someone who did not.

### 9.11 Hot-Reload (Namespace Mode) {#911-hot-reload-namespace-mode}

`config.reload()` **MUST** support namespace mode:

1. Re-read the YAML file.
2. Re-detect mode (legacy vs namespace).
3. Re-apply all registered namespace defaults.
4. Re-apply all environment variable overrides per registered namespace.
5. Re-validate per A12-NS — **but only if the originating `load()` validated.** An SDK whose `load()` accepts a validation opt-out (`validate=False` / `{validate: false}`) **MUST** carry that choice forward to `reload()`. Silently re-imposing validation on a config the caller deliberately loaded without it is a behaviour change disguised as a refresh; conversely an SDK with no such opt-out **MUST** always re-validate here. Reload is a refresh of the same config, not a stricter reload of it.
6. Atomically replace the config data tree.
7. Re-apply mount data for namespaces that were mounted (mount sources **SHOULD** be remembered).

If a mount source was `from_file`, the file **SHOULD** also be re-read during reload. If the mount source was `from_dict`, the original dict is re-applied (not re-read).

### 9.12 Cross-Language Implementation Requirements {#912-cross-language-implementation-requirements}

#### 9.12.1 Required API Surface {#9121-required-api-surface}

All SDK implementations claiming Config Bus conformance **MUST** implement:

| Method | Requirement Level | Description |
|--------|-------------------|-------------|
| `Config.register_namespace()` | MUST | Static/class method for namespace registration |
| `Config.env_map()` | MUST | Static/class method to register global bare env var → top-level config key mappings |
| `Config.load()` | MUST | Load with mode detection (legacy/namespace) |
| `Config.from_defaults()` | MUST | Create from defaults (apcore namespace only, legacy compatible) |
| `config.get(dot_path)` | MUST | Namespace-aware dot-path access |
| `config.set(dot_path, value)` | MUST | Namespace-aware dot-path mutation |
| `config.mount(ns, source)` | MUST | Attach external config source |
| `config.validate()` | MUST | A12-NS validation |
| `config.reload()` | MUST | Hot-reload with namespace support |
| `config.namespace(name)` | SHOULD | Retrieve full namespace subtree |
| `config.bind(ns, type)` | SHOULD | Typed deserialization |
| `config.get_typed(path, type)` | SHOULD | Single-value typed access |
| `Config.registered_namespaces()` | SHOULD | Introspection |

#### 9.12.2 Language-Idiomatic Naming {#9122-language-idiomatic-naming}

| Concept | Python | TypeScript | Rust |
|---------|--------|------------|------|
| Register | `register_namespace()` | `registerNamespace()` | `register_namespace()` |
| Load | `Config.load()` | `Config.load()` | `Config::load()` |
| Get | `config.get()` | `config.get()` | `config.get()` |
| Mount | `config.mount()` | `config.mount()` | `config.mount()` |
| Bind | `config.bind()` | `config.bind<T>()` | `config.bind::<T>()` |
| Namespace | `config.namespace()` | `config.namespace()` | `config.namespace()` |

> **Parameter passing style:** Each language uses its idiomatic parameter passing convention. Python uses keyword arguments (`mount("ns", from_file="path")`), TypeScript uses an options object (`mount('ns', { fromFile: 'path' })`), and Rust uses enum variants (`mount("ns", MountSource::File(...))`). The semantic contract is identical; only the surface syntax varies.

#### 9.12.3 Thread Safety {#9123-thread-safety}

All Config Bus methods **MUST** be thread-safe / concurrency-safe:

- `register_namespace()` **MUST** use a global lock or atomic registry (registrations can happen from multiple threads during framework startup).
- `get()`, `set()`, `mount()`, `reload()` **MUST** be synchronized per Config instance (same requirement as §12.7).
- `bind()` reads a snapshot — the returned object is independent and needs no synchronization.

#### 9.12.4 Error Types {#9124-error-types}

Implementations **MUST** use the following error codes (extensions to §8). All config errors inherit from the base error type (`ModuleError` in Python, equivalent in other languages) and are non-retryable (`retryable = false`), consistent with `CONFIG_NOT_FOUND` and `CONFIG_INVALID` (§8.2, §8.6):

| Error Code | Trigger | Defined in |
|------------|---------|------------|
| `CONFIG_NOT_FOUND` | Configuration file not found | §8.2 |
| `CONFIG_INVALID` | Validation failure, including namespace-level schema validation errors and strict-mode unknown namespace errors | §8.2 |
| `CONFIG_NAMESPACE_DUPLICATE` | `register_namespace` called twice for the same namespace name | This section |
| `CONFIG_NAMESPACE_RESERVED` | Attempt to register `apcore` or `_config` | This section |
| `CONFIG_ENV_PREFIX_CONFLICT` | An `env_prefix` already registered by another namespace (§9.8.2 rule 1) | This section |
| `CONFIG_MOUNT_ERROR` | Mount source file not found, invalid YAML in mount file, or mount to `_config` | This section |
| `CONFIG_BIND_ERROR` | Typed deserialization failure in `bind()` — missing fields or type mismatch between namespace data and target type | This section |
| `CONFIG_ENV_MAP_CONFLICT` | An env var name in `env_map` is already claimed by another `env_map` (global or namespace) | This section |

### 9.13 Ecosystem Integration Patterns {#913-ecosystem-integration-patterns}

#### 9.13.1 apcore Ecosystem Packages {#9131-apcore-ecosystem-packages}

Packages in the apcore ecosystem (apcore-mcp, apcore-a2a, apcore-cli, apflow, framework integrations) **SHOULD** follow this pattern:

```python
# In package __init__.py or equivalent entry point

from apcore_kit.config import Config

# Register at import time — before Config.load() is called by the application
Config.register_namespace(
    "apcore-mcp",
    schema=_resolve_schema_path("apcore-mcp.schema.json"),
    env_prefix="APCORE_MCP",   # shares APCORE_ with the apcore namespace; longest-prefix match dispatches it (§9.8.2)
    defaults={"transport": "streamable-http", "port": 8000},
)
```

**Convention for apcore ecosystem packages:**

| Package | Namespace | Env Prefix | Conflict? | Schema |
|---------|-----------|------------|-----------|--------|
| apcore (core) | `apcore` | `APCORE` | — | `apcore-config.schema.json` |
| apcore-mcp | `apcore-mcp` | `APCORE_MCP` | Shared leading `APCORE_`, resolved by longest-prefix match (§9.8.2) | `apcore-mcp.schema.json` |
| apcore-a2a | `apcore-a2a` | `APCORE_A2A` | Same as above | `apcore-a2a.schema.json` |
| apcore-cli | `apcore-cli` | `APCORE_CLI` | Same as above | `apcore-cli.schema.json` |
| apflow | `apflow` | `APFLOW` | No — disjoint from `APCORE_` | `apflow.schema.json` |
| django-apcore | `django-apcore` | `DJANGO_APCORE` | No — no `DJANGO` namespace registered | `django-apcore.schema.json` |
| fastapi-apcore | `fastapi-apcore` | `FASTAPI_APCORE` | No — no `FASTAPI` namespace registered | `fastapi-apcore.schema.json` |
| flask-apcore | `flask-apcore` | `FLASK_APCORE` | No — no `FLASK` namespace registered | `flask-apcore.schema.json` |
| nestjs-apcore | `nestjs-apcore` | `NESTJS_APCORE` | No — no `NESTJS` namespace registered | `nestjs-apcore.schema.json` |
| axum-apcore | `axum-apcore` | `AXUM_APCORE` | No — no `AXUM` namespace registered | `axum-apcore.schema.json` |

> **Why `APCORE_MCP` can share `APCORE_`.** The prefix `APCORE_` (for the `apcore` namespace) is a string prefix of `APCORE_MCP_`, so `APCORE_MCP_TRANSPORT` could be read as `apcore → mcp.transport` or as `apcore-mcp → transport`. Dispatch among registered prefixes is by longest match (§9.8.2), which gives it to `apcore-mcp`, and no apcore key begins with `mcp.`, so the other reading names no apcore key. Framework integrations like `DJANGO_APCORE` do not meet the question at all: no `DJANGO` namespace is registered, so `DJANGO_APCORE_*` is unambiguous.

#### 9.13.2 Third-Party Package Integration {#9132-third-party-package-integration}

Third-party packages that want to participate in the Config Bus **SHOULD** follow this pattern:

```python
# In third-party package setup
from apcore_kit.config import Config

# Schema is optional — register for namespace isolation and env override only
Config.register_namespace(
    "my-billing",
    env_prefix="BILLING",
    # No schema — existing config structure is not constrained by apcore
)
```

Third-party packages **MUST NOT** assume that apcore.Config is the only configuration source. The registration is additive — if the application does not use the Config Bus, the package must fall back to its own configuration mechanism:

```python
# Defensive integration pattern for third-party packages
def get_billing_config(apcore_config=None):
    """Return billing config from Config Bus if available, else standalone."""
    if apcore_config is not None:
        try:
            return apcore_config.namespace("my-billing")
        except KeyError:
            pass

    # Fallback: use own config mechanism
    return load_billing_config_standalone()
```

#### 9.13.3 Framework Integration Auto-Registration {#9133-framework-integration-auto-registration}

Framework integrations (django-apcore, fastapi-apcore, etc.) **SHOULD** auto-register their namespace when the framework loads them:

**Django:**

```python
# django_apcore/apps.py
from django.apps import AppConfig as DjangoAppConfig

class DjangoApcoreConfig(DjangoAppConfig):
    name = "django_apcore"

    def ready(self):
        from apcore_kit.config import Config
        Config.register_namespace(
            "django-apcore",
            schema=self._resolve_schema(),
            env_prefix="DJANGO_APCORE",
            defaults={"auto_register_modules": True, "url_prefix": "/api/apcore"},
        )
```

**FastAPI:**

```python
# fastapi_apcore/__init__.py
from apcore_kit.config import Config

Config.register_namespace(
    "fastapi-apcore",
    schema=_resolve_schema(),
    env_prefix="FASTAPI_APCORE",
    defaults={"auto_register_modules": True, "route_prefix": "/apcore"},
)
```

**NestJS:**

**NestJS** (no `NESTJS` namespace exists — single underscore is safe):

```typescript
// nestjs-apcore/src/index.ts
import { Config } from 'apcore-js/config';

Config.registerNamespace({
  name: 'nestjs-apcore',
  schema: resolveSchema(),
  envPrefix: 'NESTJS_APCORE',
  defaults: { autoRegisterModules: true, routePrefix: '/apcore' },
});
```

### 9.14 Config Discovery (Optional) {#914-config-discovery-optional}

Implementations **may** support automatic configuration file discovery. When `Config.load()` is called without a path argument, the following search order **SHOULD** be used:

```text
Algorithm: discover_config_file()

Search order (first match wins):
  1. $APCORE_CONFIG_FILE          — explicit override via env var
  2. ./project.yaml               — project root
  3. ./project.yml
  4. ./apcore.yaml                — apcore-specific
  5. ./apcore.yml
  6. ~/.config/apcore/config.yaml — user-level (XDG on Linux, ~/Library/Application Support on macOS)
  7. ~/.apcore/config.yaml        — legacy user-level

If no file is found:
  → Use Config.from_defaults() (apcore namespace only, no error)
```

This is a **MAY**-level feature. Implementations that do not support discovery **MUST** require an explicit path in `Config.load()`.

> **Note:** The file name does not influence mode detection. A file named `project.yaml` may contain legacy-mode content, and a file named `apcore.yaml` may contain namespace-mode content. Mode is always determined by the presence of the `apcore:` top-level key (see §9.6.1).

### 9.15 apcore Built-in Namespace Registrations {#915-apcore-built-in-namespace-registrations}

The framework pre-registers three namespaces for its own subsystems at startup, before any application `Config.load()` call: `observability` (§9.15.2), `sys_modules` (§9.15.3) and `obs` (§9.15.4). Every implementation **MUST** register all three (D-144). This applies the Config Bus pattern (§9.4) to apcore's own internal configuration — the same mechanism apcore exposes to third parties is used by apcore itself.

The namespaces promote existing flat keys that already live inside the `apcore` namespace into dedicated, independently-configurable namespaces. The migration is strictly additive: legacy mode files continue to work unchanged.

#### 9.15.1 Bootstrap Order {#9151-bootstrap-order}

```text
┌─────────────────────────────────────────────────────────────┐
│                Framework Bootstrap Order                    │
│                                                             │
│  1. Config.register_namespace("observability", ...)         │
│  2. Config.register_namespace("sys_modules", ...)           │
│     Config.register_namespace("obs", ...)                   │
│  3. [Application / ecosystem packages register their own]   │
│  4. Config.load(path)                                       │
│  5. register_sys_modules(config)                            │
└─────────────────────────────────────────────────────────────┘
```

Third-party packages **SHOULD** register their namespaces after step 2 and before step 4 (at import time). The order of the three built-in registrations among themselves is not significant.

#### 9.15.2 `observability` Namespace {#9152-observability-namespace}

Extracts the existing `observability.*` flat keys from the `apcore` namespace into a dedicated Config Bus namespace. This makes observability configuration independently addressable and allows ecosystem adapters to read a single authoritative source.

**The value sets below are not declared here.** `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json` is the
canonical declaration of every `observability.*` key, its type, its enum and its default, and
this registration **MUST** agree with it. The namespace has no schema file of its own: a
second declaration of one surface would be free to disagree with the first. `in_memory` is not
a configurable exporter value (§10.1.1 requirement 2).

```python
Config.register_namespace(
    "observability",
    # Types, enums and defaults: https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json $defs/ObservabilityConfig.
    env_prefix="APCORE_OBSERVABILITY",
    defaults={
        "tracing": {
            "enabled": False,
            "strategy": "full",        # §10.7
            "sampling_rate": 1.0,
            "exporter": "stdout",      # §10.1.1 requirement 2
            "otlp_endpoint": None,     # §10.1.1 requirement 3
        },
        "metrics": {
            "enabled": False,          # Deprecated, no effect — see §9.2.4
            "exporter": "stdout",      # Deprecated, no effect — see §9.2.4
        },
    },
)
```

The namespace **MUST** declare `tracing` and `metrics` only — the two blocks `$defs/ObservabilityConfig`
declares — and **MUST NOT** register any other block under `observability` (D-144). The settings
those other blocks would name live elsewhere: error-history bounds in `sys_modules.error_history.*`,
the platform-notify thresholds in `sys_modules.events.thresholds.*` (§9.15.3), and redaction in
`obs.redaction.*` (§10.6.1).

**Migration:** Existing `apcore.observability.*` flat keys map 1:1 to `observability.*` namespace keys. No changes required to existing configuration files.

**Environment variable examples (`env_prefix = APCORE_OBSERVABILITY`):**

```text
APCORE_OBSERVABILITY_TRACING_STRATEGY=error_first
APCORE_OBSERVABILITY_TRACING_ENABLED=true
APCORE_OBSERVABILITY_TRACING_SAMPLING_RATE=0.25
```

**Ecosystem adoption** — adapter packages **SHOULD** read from this namespace rather than maintaining their own observability defaults:

| Package | Keys to read |
|---------|-------------|
| apcore (core) | Full namespace — owns all keys |
| apcore-mcp | `tracing.strategy` |
| apcore-a2a | `tracing.strategy` |
| apcore-cli | `tracing.strategy` |
| Third-party | `tracing.*` (MAY) — read-only |

`logging.level` and `logging.format` are not listed: both are withdrawn (§9.2.4, D-67), and no
apcore code path acts on either, so an adapter reading them would read a value with no effect.

#### 9.15.3 `sys_modules` Namespace {#9153-sys_modules-namespace}

Promotes the existing `sys_modules.*` flat keys — currently read directly by `register_sys_modules()` — into a dedicated namespace, making system module configuration independently overridable without touching the `apcore` namespace.

```python
Config.register_namespace(
    "sys_modules",
    schema="https://github.com/apstack/apcore-kit/blob/main/schemas/sys-modules.schema.json",
    env_prefix="APCORE_SYS",
    defaults={
        # The two activation flags default to False, matching
        # https://github.com/apstack/apcore-kit/blob/main/schemas/sys-modules.schema.json and §6.6.3. The per-module sub-flags
        # below stay True: they select WHICH modules register once activation
        # has happened, they do not activate anything on their own.
        "enabled": False,
        "health":   {"enabled": True},
        "manifest": {"enabled": True},
        "usage": {
            "enabled": True,
            "retention_hours": 168,          # Retention for usage records in hourly buckets
            "bucketing_strategy": "hourly",  # Supported granularity
        },
        "control":  {"enabled": True},
        "error_history": {
            "max_entries_per_module": 50,
            "max_total_entries": 1000,
        },
        "events": {
            "enabled": False,
            "subscribers": [],
            "thresholds": {
                "error_rate": 0.1,
                "latency_p99_ms": 5000.0,
            },
        },
    },
)
```

!!! warning "These defaults are off, and §6.6.3 is the reason"
    `enabled` and `events.enabled` are the two flags §6.6.3 describes as the
    0 / 7 / 10 activation ladder, and both default to **false**. Registering
    this namespace with `enabled: True` would stand the system modules up in
    every project that never asked for them, and `events.enabled: True` would
    additionally stand up the three `system.control.*` **write** modules —
    the approval-gated control plane — by default. The same defaults are
    declared by `https://github.com/apstack/apcore-kit/blob/main/schemas/sys-modules.schema.json` and pinned by
    `conformance/fixtures/config_defaults.json`.

**Migration:** `register_sys_modules()` **MUST** prefer `config.namespace("sys_modules")` in namespace mode, falling back to `config.get("sys_modules.*")` in legacy mode.

**Environment variable examples (`env_prefix = APCORE_SYS`):**

```text
APCORE_SYS_ENABLED=true
APCORE_SYS_EVENTS_THRESHOLDS_ERROR_RATE=0.05
APCORE_SYS_EVENTS_ENABLED=false
```


#### 9.15.4 `obs` Namespace {#9154-obs-namespace}

Carries the configured redaction rules of §10.6.1. Its declaration is `$defs/ObsConfig` in
`https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`, and the registration **MUST** agree with it (D-144).

```python
Config.register_namespace(
    "obs",
    # Types and defaults: https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json $defs/ObsConfig.
    env_prefix="APCORE_OBS",
    defaults={
        "redaction": {
            "regex_patterns": [],
            "sensitive_keys": [...],          # the canonical default list, §10.6.1
            "replacement": "***REDACTED***",
        },
    },
)
```

#### 10.6.1 Configured Redaction Rules (`obs.redaction.*`) {#1061-configured-redaction-rules-obsredaction}

This section defines the **configuration surface** for redaction. The schema-driven
`x-sensitive` algorithm itself remains in Core PROTOCOL_SPEC §10.6.

Redaction is the union of three independent rules: schema `x-sensitive`, configured
`sensitive_keys` matched against field names, and configured `regex_patterns` matched
against string field values. A field redacted by any rule is redacted.

##### `sensitive_keys`

Each entry is interpreted by its own spelling:

| Entry contains | Interpreted as | Matched against |
|---|---|---|
| `*` or `?` | glob pattern (A25) | the whole field name |
| neither | substring | the normalized field name |

1. Both branches are case-insensitive; fold the pattern and the field name alike.
2. A glob entry is anchored: the pattern must match the entire field name.
3. The substring branch normalizes both sides: lower-case, and `-`/whitespace mapped to
   `_`; implementations **SHOULD** also collapse separators so `AccessKey` matches
   `access_key`.
4. `[`, `]`, `{`, `}` and `\` are literals, never passed to a host regex engine.
5. An empty entry is ignored.

##### `regex_patterns`

1. Each entry is a regex in the portable dialect, matched by unanchored,
   case-insensitive search against a field's value, and replaced by `replacement`.
2. Only string values are tested. Numbers, booleans, null, objects and arrays are
   descended into but never converted to strings for the test.
3. Entries **SHOULD** stay inside the portable subset: no lookaround, no
   backreferences, no inline flag groups.
4. A pattern that fails to compile **MUST** produce a diagnostic naming the pattern and
   the engine error; `validate_config()` **MUST** report it.
5. Compilation **SHOULD** happen once at load; suppression of a repeated diagnostic
   **MUST NOT** outlive the configuration it was raised for.
6. `obs.redaction.max_regex_scan_length` defaults to 65536 UTF-8 bytes per string and
   accepts nonnegative safe integers. If any value regex is active and the encoded
   string exceeds the limit, the entire value is replaced before regex scanning.

##### Protected fields

`trace_id`, `span_id`, `caller_id`, `module_id`, `target_id` are never redacted by name
or value rules, at every depth. A container reached through a protected key is still
descended into and its sensitive children are still redacted.

##### Application surfaces

The union **MUST** be applied at both:

1. log emission, including the structured record's `extra`; and
2. the executor capture point that fills `context.redacted_inputs` /
   `context.redacted_output`.

An implementation **MUST NOT** apply configured rules at one surface and only defaults
at the other. When no configuration is reachable, the documented default
`sensitive_keys` list applies — "no configuration" means defaults, never no redaction.

---

