---
description: "APCore Kit bindings and schema loading: BindingLoader metadata-only scan versus trusted direct registration, SchemaLoader and FileRefResolver, path containment, and BINDING_* errors."
---

# Bindings and Schema Loading

The Toolkit owns file-based metadata loading for `apcore-kit`: `.binding.yaml`
documents, external schema files, and `$ref` resolution for file-backed schemas.
Core keeps only pure-memory schema validation and in-memory `$ref` resolution.

## `BindingLoader`

`BindingLoader` unifies binding parsing, validation, diagnostics, and path security.
It exposes two deliberately separate entry points:

1. **Metadata-only scan** (`load`, `load_data`): parses `.binding.yaml` into
   `ScannedModule` values without importing targets or touching a Core `Registry`.
   Packs and other untrusted snapshot consumers must use this entry point.
2. **Trusted direct registration** (`load_and_register`, `register_bindings`,
   `load_binding_dir`): resolves trusted callables and registers modules into a
   Core `Registry`. This is an explicit host trust decision.

=== "Python"

    ```python
    from apcore_kit.toolkit import BindingLoader

    loader = BindingLoader()
    modules = loader.load("./bindings", recursive=True)

    # Trusted host registration:
    # loader.load_and_register("./bindings/email.binding.yaml", registry, config=config)
    ```

The loader supports a `bindings` list with fields such as `module_id`, `target`,
`description`, `input_schema`, `output_schema`, `tags`, `annotations`, `examples`,
and `display`. It rejects malformed files, missing required fields, duplicate IDs,
invalid target strings, and path violations with `BINDING_*` errors defined by the
[Toolkit Binding Loader Specification](../spec/toolkit-bindings.md).

!!! warning "Packs and untrusted snapshots"
    Pack metadata must use the metadata-only scan entry point. Never call the trusted
    direct-registration entry point on untrusted or declarative Pack content. The
    host retains the Pack snapshot lease for the full parse, schema-read, and
    validation lifetime and binds executable callables in a separate trusted step.

## `SchemaLoader` and `FileRefResolver`

`SchemaLoader` loads `<module_id>.schema.yaml` definitions from a configured schema
directory and caches parsed/resolved documents. `FileRefResolver` resolves relative
file `$ref` paths beneath the configured schema root, enforces path containment,
and hands the resulting document set to Core's in-memory resolver for cycle and
depth enforcement (`SCHEMA_CIRCULAR_REF`, `SCHEMA_MAX_DEPTH_EXCEEDED`).

=== "Python"

    ```python
    from apcore_kit.toolkit import SchemaLoader

    loader = SchemaLoader(schemas_dir="./schemas")
    schema_def = loader.load("users.get_user")
    ```

=== "TypeScript"

    ```typescript
    import { SchemaLoader } from "apcore-kit/toolkit";

    const loader = new SchemaLoader(undefined, "./schemas");
    const schemaDef = loader.load("users.get_user");
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::SchemaLoader;

    let mut loader = SchemaLoader::new().with_schemas_dir("./schemas");
    let schema_def = loader.load("users.get_user")?;
    ```

## Schema utilities

Toolkit schema utilities support flattening language-native parameter models and
enriching descriptions; model flattening is Python-focused (`flatten_pydantic_params`)
while TypeScript and Rust use their native typing systems. The shared
`openai_strict` compatibility validator lives in the Toolkit and is consumed by both
`BindingLoader` and the gated MCP OpenAI converter; see
[OpenAI converter and strict schemas](../surfaces/mcp-openai.md).

## Error and security model

- Path traversal, symlink escape, invalid targets, missing callables, malformed YAML,
  and strict-schema incompatibility use Toolkit error codes, not ad-hoc exceptions.
- Loading a directory is all-or-nothing on malformed input; a single bad file aborts
  the scan.
- Authoring host files are trusted inputs. Packs snapshots receive metadata-only
  parsing plus snapshot-lease confinement.

## Related pages

- [Toolkit Binding Loader Specification](../spec/toolkit-bindings.md)
- [Toolkit Discovery Specification](../spec/toolkit-discovery.md)
- [OpenAPI converter and strict schemas](../surfaces/mcp-openai.md)
- [Packages and imports](../reference/packages.md)
- [Host Layers overview](index.md)
