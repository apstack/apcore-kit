---
description: "APCore Kit Toolkit discovery and scanning: ScannedModule, BaseScanner, explicit filesystem discovery, ConventionScanner, and current cross-SDK import paths."
---

# Discovery and Scanning

The Toolkit's metadata pipeline starts with a `ScannedModule`: a portable description
of one capability (`module_id`, `description`, input/output JSON Schema, tags,
annotations, examples, display overlay, and optional metadata). Framework adapters
and the Toolkit turn routes, convention functions, and OpenAPI operations into the
same shape.

## `ScannedModule` and `BaseScanner`

`BaseScanner` is the shared base for adapter and convention scanners. It provides the
common `filter_modules`, `deduplicate_ids`, and behavioral annotation inference
helpers. Import it from the Toolkit, not from `apcore`.

=== "Python"

    ```python
    from apcore_kit.toolkit import BaseScanner, ScannedModule

    class MyScanner(BaseScanner):
        def scan(self, **kwargs):
            return [
                ScannedModule(
                    module_id="users.get_user",
                    description="Get a user by ID",
                    input_schema={
                        "type": "object",
                        "properties": {"id": {"type": "integer"}},
                        "required": ["id"],
                    },
                    output_schema={
                        "type": "object",
                        "properties": {"name": {"type": "string"}},
                    },
                    tags=["users"],
                    target="myapp.views:get_user",
                )
            ]

        def get_source_name(self):
            return "my-framework"
    ```

=== "TypeScript"

    ```typescript
    import { BaseScanner, createScannedModule, type ScannedModule } from "apcore-kit/toolkit";

    class MyScanner extends BaseScanner {
      scan(): ScannedModule[] {
        return [
          createScannedModule({
            moduleId: "users.get_user",
            description: "Get a user by ID",
            inputSchema: {
              type: "object",
              properties: { id: { type: "integer" } },
              required: ["id"],
            },
            outputSchema: {
              type: "object",
              properties: { name: { type: "string" } },
            },
            tags: ["users"],
            target: "myapp.views:get_user",
          }),
        ];
      }

      getSourceName(): string {
        return "my-framework";
      }
    }
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::ScannedModule;
    use serde_json::json;

    let module = ScannedModule::new(
        "users.get_user".to_string(),
        "Get a user by ID".to_string(),
        json!({
            "type": "object",
            "properties": {"id": {"type": "integer"}},
            "required": ["id"]
        }),
        json!({
            "type": "object",
            "properties": {"name": {"type": "string"}}
        }),
        vec!["users".to_string()],
        "myapp.views:get_user".to_string(),
    );
    ```

The exact scanner trait/struct APIs follow each SDK's `BaseScanner` / `ScannedModule`
types. TypeScript and Rust use camelCase / snake_case equivalents of the same fields.

## Explicit filesystem discovery

Filesystem discovery is an explicit Toolkit capability, not a Core behavior. Core's
`Registry` is pure-memory and never scans a filesystem, follows symlinks for
registration, or watches for changes. A host opts into discovery by calling the
Toolkit helpers, then registers discovered modules through Core's public API.

=== "Python"

    ```python
    from apcore_kit.toolkit import create_discovery_registry, scan_extensions

    discovered = scan_extensions("./extensions", max_depth=8, follow_symlinks=False)
    registry = create_discovery_registry(["./extensions"])
    ```

=== "TypeScript"

    ```typescript
    import { createDiscoveryRegistry, scanExtensions } from "apcore-kit/toolkit";

    const discovered = scanExtensions("./extensions", 8);
    const registry = await createDiscoveryRegistry(["./extensions"]);
    ```

=== "Rust"

    ```rust
    use std::path::Path;

    use apcore_kit::toolkit::scan_extensions;

    let discovered = scan_extensions(Path::new("./extensions"), 8, false, None, &[])?;
    ```

Discovery is bounded (`max_depth`, default 8), ignores hidden entries, refuses
symlink escapes, and derives canonical module IDs from relative paths. The full
layout, containment rules, and ID derivation algorithm are in the
[Toolkit Discovery Specification](../spec/toolkit-discovery.md).

## Convention scanning

`ConventionScanner` (Python) discovers plain functions in a convention-based
`commands/` directory without decorators or `apcore` imports. It is intentionally
Python-only; TypeScript and Rust use explicit scanners or bindings.

## OpenAPI scanning

Use [OpenAPI scanner and extraction](toolkit-openapi.md) for
`OpenAPIScanner`, `derive_module_id`, `load_spec`, and effective-parameter scanning.

## Bindings and output

- Load metadata from `.binding.yaml` files with [Bindings and schema loading](toolkit-bindings.md).
- Persist scanned modules with [Output writers and HTTP proxy](toolkit-writers.md).
- Render descriptions with [Surface formatting](toolkit-formatting.md).

## Related pages

- [Toolkit overview](../toolkit/index.md) · [Toolkit quickstart](../toolkit/getting-started.md)
- [Toolkit Discovery Specification](../spec/toolkit-discovery.md)
- [Toolkit Binding Loader Specification](../spec/toolkit-bindings.md)
- [Host Layers overview](index.md)
