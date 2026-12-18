---
description: "APCore Kit output writers and HTTP proxy plumbing: YAMLWriter, language writers, RegistryWriter, HTTPProxyRegistryWriter, verifiers, OpenAPI proxy hazards, and shared http-proxy/openapi seams."
---

# Output Writers and HTTP Proxy

The Toolkit writes `ScannedModule` metadata into bindings, language wrappers, or
live Core registries. HTTP proxy output is an opt-in shared capability used by
framework adapters and the MCP/A2A OpenAPI backends.

## Writers

| Writer | Output |
| --- | --- |
| `YAMLWriter` | One `.binding.yaml` file per module (round-trips with `BindingLoader`) |
| Language writers | `PythonWriter` (Python), `TypeScriptWriter` (TypeScript), and `RustWriter` (Rust) generate language-native wrappers/modules |
| `RegistryWriter` | Registers scanned modules directly into a Core `Registry` |
| `HTTPProxyRegistryWriter` | Registers scanned modules as HTTP proxy modules that forward requests to a target API |

Writers return per-module `WriteResult` records and can run a `Verifier` chain
(`run_verifier_chain` with YAML/JSON/syntax/registry/ magic-bytes verifiers).
`YAMLWriter.write(modules, output_dir, dry_run=False, verify=False, verifiers=None)`
preserves top-level `display` overlays when present and stamps `spec_version: "1.0"`
on each binding document.

=== "Python"

    ```python
    from apcore_kit.toolkit import YAMLWriter, RegistryWriter, HTTPProxyRegistryWriter

    results = YAMLWriter().write(scanned_modules, "./bindings", verify=True)
    RegistryWriter().write(scanned_modules, registry)

    proxy_writer = HTTPProxyRegistryWriter(
        base_url="https://api.example.com",
        auth_header_factory=lambda: {"Authorization": "Bearer token"},
        timeout=30.0,
    )
    proxy_results = proxy_writer.write(scanned_modules, registry)
    ```

=== "TypeScript"

    ```typescript
    import {
      HTTPProxyRegistryWriter,
      YAMLWriter,
    } from "apcore-kit/toolkit";

    const yamlResults = new YAMLWriter().write(scannedModules, "./bindings");
    const proxyWriter = new HTTPProxyRegistryWriter({
      baseUrl: "https://api.example.com",
      timeoutMs: 30_000,
    });
    const proxyResults = proxyWriter.write(scannedModules, registry);
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::{HTTPProxyRegistryWriter, YAMLWriter};

    let yaml_results = YAMLWriter.write(&scanned_modules, "./bindings", false, false, None)?;
    let proxy = HTTPProxyRegistryWriter::new(
        "https://api.example.com".to_string(),
        None,
        30.0,
    )?;
    let proxy_results = proxy.write(&scanned_modules, &registry);
    ```

Availability is gated per SDK: Python exposes the proxy writer through the
`http-proxy` extra (or `openapi`, which includes it); TypeScript ships it in the
Toolkit/Node entries; Rust requires the `http-proxy` feature (enabled by `openapi`).

## HTTP proxy contract

`HTTPProxyRegistryWriter` validates its configuration up front:

- `base_url` must use `http` or `https`; other schemes raise an error.
- `timeout` must be a finite positive number.
- `write(modules, registry)` registers one proxy module per scanned module and
  returns `WriteResult` values; registration failures are reported per module
  without aborting the remaining modules.

The proxy reads route metadata carried by the scanner (`http_method`, path/query
parameters, request body rules) rather than guessing from the module ID.
`read_proxy_route` / `proxy_uses_json_body` are shared helpers for resolving that
metadata. Effective-parameter scans should run
`detect_effective_proxy_hazards` / `validate_effective_proxy_modules` before
enabling proxy execution; unresolved or unsafe route metadata is surfaced as a
hazard rather than silently forwarded.

## Security boundaries

!!! danger "Treat proxied operations according to their real consequences"
    An OpenAPI document or scanned module describes request/response shape, not
    whether an operation is destructive. The Toolkit does not infer
    `requires_approval` from HTTP methods. Use a default-deny ACL, explicit allow
    rules, and explicit annotations/approval requirements for side-effecting
    operations. Use a trusted `base_url` and confine proxy routes to the intended
    upstream API.

- Proxy execution runs through Core's governed pipeline because it registers
  modules into Core's `Registry`; do not bypass `Executor`.
- `http-proxy` and `openapi` are shared seams across Toolkit, CLI, MCP, and A2A:
  one proxy writer and route-metadata contract avoid duplicated backend logic.
- Rust gates the proxy writer and `load_spec`/hazard helpers behind `http-proxy`
  (see [Packages and imports](../reference/packages.md)).

## Related pages

- [OpenAPI scanner and extraction](toolkit-openapi.md)
- [Bindings and schema loading](toolkit-bindings.md)
- [Surface formatting](toolkit-formatting.md)
- [MCP surface](../mcp/index.md) · [A2A surface](../a2a/index.md) · [CLI surface](../cli/index.md)
- [Host Layers overview](index.md)
