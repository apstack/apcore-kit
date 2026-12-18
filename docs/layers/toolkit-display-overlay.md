---
description: "APCore Kit display overlay: DisplayResolver resolves sparse .binding.yaml presentation fields into metadata[display] for CLI, MCP, and A2A surfaces; ScannedModule.display remains the sparse persistence slot."
---

# Display Overlay

`DisplayResolver` applies a sparse `.binding.yaml` display overlay to `ScannedModule`
values. It resolves presentation fields (`alias`, `description`, `guidance`, `tags`,
and `documentation`) into `metadata["display"]` for downstream MCP, A2A, and CLI
consumers without changing the canonical `module_id`, schemas, or target.

## `DisplayResolver`

| Language | Import |
| --- | --- |
| Python | `from apcore_kit.toolkit import DisplayResolver` |
| TypeScript | `import { DisplayResolver } from "apcore-kit/toolkit"` |
| Rust | `apcore_kit::toolkit::DisplayResolver` |

The resolver accepts either a `binding_path` (a single `.binding.yaml` file or a
directory of `*.binding.yaml`) or pre-parsed `binding_data` (`{"bindings": [...]}` or
a `module_id → entry` map). `binding_data` takes precedence over `binding_path`.

=== "Python"

    ```python
    from apcore_kit.toolkit import DisplayResolver

    resolver = DisplayResolver()
    resolved = resolver.resolve(scanned_modules, binding_path="./bindings")
    # or: resolved = resolver.resolve(scanned_modules, binding_data=binding_data)
    ```

=== "TypeScript"

    ```typescript
    import { DisplayResolver } from "apcore-kit/toolkit";

    const resolver = new DisplayResolver();
    const resolved = resolver.resolve(scannedModules, {
      bindingPath: "./bindings",
    });
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::DisplayResolver;

    let resolver = DisplayResolver::default();
    let resolved = resolver.resolve(modules, Some(std::path::Path::new("./bindings")), None)?;
    ```

## Resolution behavior

- Each presentation field resolves through its overlay/binding chain; sparse entries
  fall back to scanner-derived defaults (aliases fall back to `module_id`, description
  to the scanned description, tags to scanned tags).
- `resolve()` returns a new list with **all** modules carrying resolved
  `metadata["display"]` for the surfaces, even when no binding entry matches; defaults
  are used for unmatched modules.
- **MCP alias validation** is strict: MCP aliases must satisfy MCP naming constraints
  and must not collide with another module alias or shadow another module ID.
  Violations raise `ValueError` (Python) / `Error` (TypeScript) /
  `DisplayResolverError` (Rust).
- **Malformed binding data** is not raised: all SDKs log a warning and continue with
  an empty overlay, still populating defaults. Validate untrusted binding files
  separately if fail-fast behavior is required.
- Match counts are logged (`matched N of M`); a loaded map that matches zero modules
  produces a warning.

## Sparse persistence vs resolved metadata

`ScannedModule` has an independent optional `display` field containing the **sparse**
overlay shape users write in `.binding.yaml`. `YAMLWriter` persists it;
`BindingLoader` reads it back for round-trip workflows. By contrast,
`DisplayResolver` writes the fully resolved `metadata["display"]` for surface
consumers. Feeding a sparse `ScannedModule.display` into `DisplayResolver` requires
wrapping it as binding data (`{"bindings": [{"module_id": ..., "display": ...}]}`) or
letting the surface consumers read the resolved metadata.

## Related pages

- [Surface formatting](toolkit-formatting.md)
- [Bindings and schema loading](toolkit-bindings.md)
- [Toolkit Binding Loader Specification](../spec/toolkit-bindings.md)
- [MCP surface](../mcp/index.md) · [A2A surface](../a2a/index.md) · [CLI surface](../cli/index.md)
- [Host Layers overview](index.md)
