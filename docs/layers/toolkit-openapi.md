---
description: "APCore Kit OpenAPI scanner and schema extraction: OpenAPIScanner, derive_module_id, normalize_module_id, load_spec, effective parameter scanning, proxy hazard checks, and cross-SDK examples."
---

# OpenAPI Scanner and Extraction

The Toolkit turns OpenAPI 3.0/3.1 documents into portable `ScannedModule` values and
provides the schema-extraction primitives used by the scanner and adapters. It is a
pure metadata layer: live HTTP fetching is an explicit optional helper, and OpenAPI
proxy execution is an opt-in adapter backend.

## `OpenAPIScanner`

=== "Python"

    ```python
    from apcore_kit.toolkit import OpenAPIScanner, load_spec

    spec = load_spec("https://api.example.com/openapi.json")  # or a local path
    modules = OpenAPIScanner().scan(
        spec,
        include=r"^users\.",
        exclude=None,
        base_path_prefix=None,
        include_deprecated=True,
    )
    ```

=== "TypeScript"

    ```typescript
    import { OpenAPIScanner, loadSpec } from "apcore-kit/toolkit";

    const spec = await loadSpec("https://api.example.com/openapi.json");
    const modules = new OpenAPIScanner().scan(spec, {
      include: "^users\\.",
      basePathPrefix: undefined,
      includeDeprecated: true,
    });
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::{OpenAPIScanner, ScanOptions, load_spec};

    let spec = load_spec("https://api.example.com/openapi.json").await?;
    let modules = OpenAPIScanner::new().scan(
        &spec,
        &ScanOptions {
            include: Some("^users\\.".into()),
            exclude: None,
            base_path_prefix: None,
            include_deprecated: true,
        },
    ).await?;
    ```

`scan` accepts extension hooks: `transform_operation`, `derive_module_id`, and
`transform_module` (camelCase equivalents in TypeScript). Returning `None`/`null` from
a hook means "no opinion" for ID derivation and "drop this item" for the other hooks.
Python and TypeScript scanning are synchronous; Rust `scan` is `async` and
`OpenAPIScanner` is a standalone struct there rather than a `BaseScanner` impl.

## Effective parameter scanning and proxy hazards

`scan_with_effective_parameters` (TypeScript `scanWithEffectiveParameters`, Rust
`scan_with_effective_parameters`) computes the effective input schema after parameter
locations, serialization rules, and request-body resolution. Pair it with:

- `OpenApiProxyInputs` / `OpenApiParameterProblem` for parameter diagnostics
- `detect_effective_proxy_hazards` / `validate_effective_proxy_modules` for proxy
  safety checks (unresolved path parameters, unsafe/incomplete HTTP method or route
  metadata, missing annotations)

See the [Output writers and HTTP proxy](toolkit-writers.md) page for executing
OpenAPI modules as HTTP proxies.

## Module ID derivation

- `derive_module_id(path, method, operation)` derives a stable ID from
  `operationId` when present, otherwise from the path segments and lowercased method.
  IDs are normalized into APCore's canonical ID alphabet.
- `normalize_module_id(candidate)` inserts word boundaries, replaces characters
  outside `[A-Za-z0-9_.]` with `_`, lowercases, strips leading underscores per
  segment, drops empty segments, and joins with `.`.
- `legality_warning(module_id)` returns a warning when a segment still does not match
  `^[a-z][a-z0-9_]*$` (for example, a segment beginning with a digit). Warnings name
  the offending segment and suggest a `derive_module_id` / `transform_module` hook.
- The scanner applies `normalize_module_id` again to the final ID after hooks and
  `base_path_prefix`.

## Schema extraction primitives

The Toolkit also exports operation-level helpers used by the scanner and framework
adapters:

| Function | Purpose |
| --- | --- |
| `extract_input_schema(operation, doc)` | Merge path, query, and request-body parameters into one object JSON Schema |
| `extract_output_schema(operation, doc)` | Extract the response schema from `200`/`201` responses |
| `resolve_ref(ref, doc)` / `resolve_schema(schema, doc)` | Resolve internal JSON Pointers / top-level `$ref` |
| `deep_resolve_refs(schema, doc)` | Recursively inline nested `$ref` values (depth-limited) |

These helpers perform pure-document transformation; Core remains the authority for
runtime schema validation, `$ref` cycle detection, and depth enforcement.

## `load_spec` is explicit I/O

`load_spec(source, ...)` loads a local path or fetches an `http(s)://` URL with
optional headers, `auth_header_factory`, and timeout. It is a convenience helper
outside the pure scanner contract:

!!! note "Rust feature gating"
    In Rust, `OpenAPIScanner` and the pure schema-extraction helpers are in the
    `toolkit` layer; `load_spec` and the effective-proxy hazard helpers require the
    `http-proxy` Cargo feature.

- The URL/path is trusted input and is taken verbatim; callers accepting URLs from
  untrusted sources must implement their own allowlisting to avoid SSRF.
- For protected specs, pass explicit headers or an auth header factory.
- In Rust, `load_spec` is async; Python/TypeScript provide sync and optional async
  variants as documented by the SDK.

## OpenAPI backend safety

An OpenAPI document describes request/response shape, not consequences. The scanner
never infers `requires_approval` from write methods or paths. If you expose scanned
modules through the MCP or A2A OpenAPI backend:

- use a default-deny ACL policy plus explicit allow rules;
- annotate side-effecting operations explicitly and require approval;
- use a prefix/mount to isolate module IDs and avoid collisions;
- review the generated project/route metadata before enabling HTTP proxying.

## Related pages

- [Discovery and scanning](toolkit-scanning.md)
- [Output writers and HTTP proxy](toolkit-writers.md)
- [MCP surface](../mcp/index.md) · [MCP OpenAI converter](../surfaces/mcp-openai.md)
- [A2A surface](../a2a/index.md) · [CLI surface](../cli/index.md)
- [Host Layers overview](index.md)
