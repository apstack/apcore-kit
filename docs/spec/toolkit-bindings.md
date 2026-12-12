---
description: "Normative apcore-kit/toolkit external schema binding specification: file format, target resolution, schema sources, auto_schema, discovery, validation, and BINDING_* errors migrated from apcore PROTOCOL_SPEC §5.12."
---

# Toolkit Binding Loader Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC §5.12
> (External Schema Binding) in the 0.35 / 0.3 split.
> **Core boundary:** `apcore` keeps pure-memory `@module` / `module()` registration and
> protocol-neutral `to_strict_schema()`. File reading, YAML parsing, target import,
> binding discovery, and `openai_strict` compatibility checks live in
> `apcore-kit/toolkit`.
> **Implementation:** `toolkit/binding_loader` in Python, TypeScript, and Rust, plus the
> pure-data `BindingLoader` described in
> [Binding Loader](../toolkit/features/binding-loader.md).

## 1. Normative Statement

Implementations **MUST** support external schema binding files, mapping existing
callables to apcore modules through YAML with no code modification. The layer exposes
two entry points:

1. **Metadata-only scan** — parses files into `ScannedModule` values. It never imports
   the target and never touches Core's registry.
2. **Trusted direct registration** — resolves targets and registers modules into a Core
   `Registry`.

Packs and other untrusted snapshot consumers **MUST** use only the metadata-only entry
point. Direct registration is a host trust decision, not a data-loading convenience.

## 2. Binding File Format

A binding file is YAML with a `bindings` list:

```yaml
# bindings/email.binding.yaml
spec_version: "1.0"
bindings:
  - module_id: "email.send"
    target: "myapp.services.email:send_email"
    description: "Send email"
    input_schema:
      type: object
      properties:
        to: {type: string}
        subject: {type: string}
        body: {type: string}
      required: [to, subject, body]
    output_schema:
      type: object
      properties:
        success: {type: boolean}
        message_id: {type: string}
```

Top-level keys:

| Key | Type | Required | Meaning |
|---|---|---|---|
| `spec_version` | string | MAY | `"1.0"` is the only defined version. Missing means `"1.0"` with a warning; other values warn and load best-effort. |
| `bindings` | array | MUST | Binding entries. |

A document that cannot be read or parsed, is not a mapping, has no `bindings` list, or
contains an entry without `module_id` / `target` **MUST** fail with
`BINDING_FILE_INVALID`. A key outside `spec_version` and `bindings`, or an entry field
outside the table below, **MUST** also fail: an unknown key is treated as a typo, not a
forward-compatible extension (D-139).

Entry fields:

| Field | Type | Required | Meaning |
|---|---|---|---|
| `module_id` | string | MUST | Canonical Core module ID |
| `target` | string | MUST | Callable reference (§4) |
| `description` | string | SHOULD | Module description |
| `documentation` | string | MAY | Extended documentation |
| `input_schema` | object | Conditional | Explicit input schema |
| `output_schema` | object | Conditional | Explicit output schema |
| `auto_schema` | boolean \| string | Conditional | Infer schemas (§6) |
| `schema_ref` | string | MAY | External schema file (§5) |
| `annotations` | object | MAY | Full Core annotation set, including `extra` |
| `tags` | array | MAY | Tags |
| `version` | string | MAY | Default `"1.0.0"` |
| `metadata` | object | MAY | Extension metadata |
| `display` | object | MAY | Surface presentation overlay |

All annotation fields **MUST** be carried onto the registered module, including
`extra`.

### 2.1 Schema source selection

Each entry takes schemas from exactly one source:

1. **Explicit** — `input_schema` and `output_schema` together. Supplying only one
   **MUST** fail with `BINDING_FILE_INVALID`; the missing side is never defaulted.
2. **External file** — `schema_ref` (§5).
3. **Auto** — `auto_schema` (§6).
4. **Implicit auto** — no schema source named above; infer as under `auto_schema: true`.

Naming fields from more than one of sources 1–3 **MUST** fail with
`BINDING_SCHEMA_MODE_CONFLICT`.

## 3. Pure-Data versus Registration

The metadata-only loader preserves the structure and defaults of `ScannedModule` and
rejects runtime-only fields (`auto_schema`, `schema_ref`) because it cannot resolve
them. The trusted registration entry point resolves them, validates the resulting
schemas, imports the target, and registers the module.

The pure-data contract, field mapping, strict/loose modes, pattern matching, and
per-language error shapes are specified in
[Binding Loader](../toolkit/features/binding-loader.md).

## 4. Target Resolution

`target` uses `module.path:callable_name` (or `module.path:ClassName.method_name`).

```text
resolve_target(target_string):
  1. Split on ":" into (module_path, callable_name)
     no ":" -> BINDING_INVALID_TARGET
  2. Import module_path
     import failure -> BINDING_MODULE_NOT_FOUND
  3. If callable_name contains ".":
     a. find the class in the module
     b. instantiate it with no arguments
     c. find the method on the instance
     any failure -> BINDING_CALLABLE_NOT_FOUND
  4. Otherwise find callable_name in the module
     missing -> BINDING_CALLABLE_NOT_FOUND
  5. Require the result to be callable
     not callable -> BINDING_NOT_CALLABLE
  6. Return the callable
```

`module_path` is resolved by the host language's module system (Python
`importlib.import_module`, ECMAScript dynamic `import()`). It is **never** resolved
relative to the binding file's directory. A binding file selects capabilities the host
already has; joining the path against the file would make reachable code depend on file
location.

An implementation whose loader accepts filesystem paths or URLs **MUST** reject a
`module_path` containing `..` or a `file:` URL with `BINDING_INVALID_TARGET`. A host
**MAY** restrict targets to trusted package prefixes; a target outside the allowlist
fails with `BINDING_INVALID_TARGET` before any import.

Rust has no runtime import. It treats `target` as an opaque key into a
`TypedBindingHandler` map supplied by the application. A binding whose target has no
handler **MUST** fail with `BINDING_MODULE_NOT_FOUND`.

## 5. Schema References

`schema_ref` names a YAML file relative to the directory of the binding file that
contains it — unlike `target`, it names data, not code:

```yaml
bindings:
  - module_id: "email.send"
    target: "myapp.services.email:send_email"
    schema_ref: "../schemas/email.send.schema.yaml"
```

The referenced file has top-level `input_schema` and `output_schema`; an omitted key
yields an empty schema object. A missing or unparsable reference **MUST** fail with
`BINDING_FILE_INVALID`. Path containment is enforced against the configured schema
root; a resolved path outside it is refused.

## 6. `auto_schema`

When inference is enabled, schemas are inferred from the target. A language with
runtime type annotations **MUST** reuse the Core `generate_schema_from_function`
algorithm (PROTOCOL_SPEC §5.11.4). A language without them infers from schema values
exported beside the target, or carried by the supplied handler.

| Value | Meaning |
|---|---|
| `true`, `"true"`, `"permissive"` | Infer as the target's types are. |
| `"strict"` | Infer, then check against the OpenAI/Anthropic structured-output keyword set; incompatible schemas fail `BINDING_STRICT_SCHEMA_INCOMPATIBLE`. |
| `false` | Disable inference. With no other source, fail `BINDING_SCHEMA_INFERENCE_FAILED`. |

Any other value **MUST** fail with `BINDING_FILE_INVALID`. Implicit auto mode behaves
as `auto_schema: true`.

Inference failure — in any mode, implicit included — **MUST** fail with
`BINDING_SCHEMA_INFERENCE_FAILED`. Implementations **MUST NOT** substitute a permissive
schema: that would register a module whose inputs are never validated.

The strict check is the shared `openai_strict` utility. Both this loader and the MCP
OpenAI converter consume it, so there is one keyword set and one verdict.

## 7. Discovery

Binding discovery is user-invoked, never a lifecycle event:

```yaml
bindings:
  dir: "./bindings"
  pattern: "*.binding.yaml"
```

The section has exactly these two keys.

1. With no explicit directory argument, the loader resolves `bindings.dir` by the
   ordinary config precedence (environment, config file, default `./bindings`) and
   matches entry **names** against `bindings.pattern` using Core's A25 glob algorithm.
   It does not recurse unless the caller asks.
2. An explicit argument wins over configuration. The loader **MUST NOT** read
   `APCORE_BINDINGS_DIR` directly; the environment tier arrives through the config
   override chain.
3. No client or framework initialisation may scan a binding directory automatically.
4. A relative `bindings.dir` is path-typed; what it resolves against follows the config
   path rules.
5. A resolved directory that does not exist **MUST** fail, naming the directory. It
   **MUST NOT** return an empty result.
6. A pattern is never rejected for syntax; a pattern matching no file yields no
   modules and is not an error.

A missing binding directory is a mistake the caller asked about; unlike `acl.root`,
binding loading is not an automatic startup scan, so silence would hide the mistake.

## 8. Validation Rules

Before registration the loader **MUST** validate:

1. `module_id` is a canonical Core ID (§2.7).
2. `target` resolves to a callable (or a trusted handler in Rust).
3. Schemas are valid, explicit or inferred.
4. `module_id` does not conflict with an existing registration.
5. The document conforms to `binding.schema.json`.

Metadata-only scans perform the structural checks and schema-source conflict checks
that do not require importing the target; strict mode additionally requires the inline
schema pair.

## 9. Error Codes

| Code | Trigger |
|---|---|
| `BINDING_INVALID_TARGET` | Malformed target, rejected path/URL, or target outside the trusted prefix allowlist |
| `BINDING_MODULE_NOT_FOUND` | Module cannot be imported; Rust target has no handler |
| `BINDING_CALLABLE_NOT_FOUND` | Class, method, or function is missing |
| `BINDING_NOT_CALLABLE` | Resolved object is not callable |
| `BINDING_SCHEMA_INFERENCE_FAILED` | Inference impossible, or `auto_schema: false` with no other source. Deprecated alias: `BINDING_SCHEMA_MISSING` |
| `BINDING_SCHEMA_MODE_CONFLICT` | More than one of explicit / `schema_ref` / `auto_schema` is used |
| `BINDING_STRICT_SCHEMA_INCOMPATIBLE` | `auto_schema: "strict"` and the inferred schema fails the strict check |
| `BINDING_FILE_INVALID` | Unreadable/malformed file, missing `bindings` list, missing `module_id`/`target`, one-sided inline schema, invalid `auto_schema`, missing/malformed `schema_ref`, or missing resolved directory |

All codes are registered through Core's official error-code layer by `apcore-kit`.

## Related Specifications

- [Toolkit Discovery Specification](./toolkit-discovery.md)
- [Runtime Specification](./runtime.md)
- [Binding Loader feature](../toolkit/features/binding-loader.md)
- [Schema Utilities](../toolkit/features/pydantic.md)
- Core PROTOCOL_SPEC §2 (canonical IDs), §4 (schemas), §9.2 (config precedence)
