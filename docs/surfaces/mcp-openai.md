---
description: "MCP OpenAI converter and shared OpenAI strict-schema validator: OpenAIConverter, to_openai_tools, strict-mode compatibility diagnostics, tool name normalization, and independently gated entry points."
---

# MCP OpenAI Converter and Strict Schemas

The Toolkit's lightweight `openai_strict` validator and MCP's OpenAI converter form
one shared seam. `BindingLoader` and the MCP OpenAI converter use the **same**
strict-schema compatibility implementation, and the converter is independently gated
so transport-only MCP does not eagerly pull the Toolkit.

## Shared `openai_strict` validator

The validator lives in `apcore-kit/toolkit` (zero heavy dependencies) and is
consumed by both Toolkit's `BindingLoader` and MCP's OpenAI converter.

- Python: `from apcore_kit.toolkit import detect_openai_strict_incompatibilities, assert_openai_strict_compatible`
- TypeScript: `import { detectOpenAIStrictIncompatibilities, assertOpenAIStrictCompatible } from "apcore-kit/toolkit"`
- Rust: `apcore_kit::toolkit::{detect_openai_strict_incompatibilities, assert_openai_strict_compatible}`

`detect_openai_strict_incompatibilities(schema)` returns a sorted list of JSON-path
diagnostics (for example `$.tags.uniqueItems` or `$.created.format=uri`); an empty
list means the schema is compatible. `assert_openai_strict_compatible(schema, ...)`
raises `BindingStrictSchemaIncompatibleError` (`BINDING_STRICT_SCHEMA_INCOMPATIBLE`)
with the module ID and diagnostics when incompatible.

Compatibility rules:

- Unsupported keywords under `strict: true` include `allOf`, `if`/`then`/`else`,
  `not`, `oneOf`, `dependentRequired`, `dependentSchemas`, `patternProperties`,
  `unevaluatedProperties`, `maxLength`/`minLength`, `maxProperties`/`minProperties`,
  `propertyNames`, `additionalItems`, `contains`, `minContains`/`maxContains`,
  `prefixItems`, `unevaluatedItems`, and `uniqueItems`.
- `anyOf` is supported except at the root schema.
- Only the nine supported `format` values are accepted (`date-time`, `time`, `date`,
  `duration`, `email`, `hostname`, `ipv4`, `ipv6`, `uuid`).
- Detection **never rewrites** the schema; report diagnostics and fix or explicitly
  opt out of strict mode rather than silently downgrading constructs such as `oneOf`.

## `OpenAIConverter` / `to_openai_tools`

The converter turns Registry modules into OpenAI function/tool definitions. It
normalizes dotted module IDs to OpenAI-compatible names (dots to hyphens) and
reports duplicate normalized names instead of emitting ambiguous tools.

=== "Python"

    ```python
    from apcore_kit.mcp import OpenAIConverter, to_openai_tools

    tools = OpenAIConverter().convert_registry(
        registry,
        strict=True,
        embed_annotations=False,
        tags=None,
        prefix=None,
    )

    # Thin convenience delegator around APCoreMCP.to_openai_tools:
    tools = to_openai_tools(registry, strict=True)
    ```

=== "TypeScript"

    ```typescript
    // Independently gated entry point; transport-only apcore-kit/mcp does not load it.
    import { OpenAIConverter, toOpenaiTools } from "apcore-kit/mcp/openai";

    const tools = toOpenaiTools(registry, { strict: true });
    ```

=== "Rust"

    ```rust
    // Enable the `mcp-openai` feature (implies `mcp` and `toolkit`).
    use apcore_kit::mcp::{OpenAIConverter, ConvertOptions, to_openai_tools};
    ```

Key options:

- `strict` (default `true`): apply OpenAI strict-mode transformations, including
  `additionalProperties: false`, hoisting properties into `required` (with optional
  fields widened to nullable), and emitting `strict: true` on the function
  definition. Callers may opt out with `strict=False` where supported.
- `embed_annotations`: append behavioral annotation hints to descriptions.
- `rich_description`: use Toolkit Markdown rendering when available; falls back to
  the plain description with a warning when the Toolkit rendering dependency is
  absent.
- `tags` / `prefix`: filter the Registry modules included in the export.

## Gating and isolation

- Python: `apcore_kit.mcp.converters.openai` holds the converter implementation;
  `apcore_kit.mcp` also exports `OpenAIConverter` and `to_openai_tools` for
  compatibility.
- TypeScript: import from `apcore-kit/mcp/openai`; the transport-only
  `apcore-kit/mcp` root does not eagerly import the converter or the shared Toolkit
  validator.
- Rust: enable the `mcp-openai` feature; it implies `mcp` + `toolkit` and re-exports
  `OpenAIConverter`, `ConvertOptions`, and `to_openai_tools` from `apcore_kit::mcp`.
- The converter validates strict schemas through the shared Toolkit validator;
  transport-only MCP installs remain free of Toolkit dependencies when the OpenAI
  converter is not used.

## Related pages

- [MCP surface](../mcp/index.md) · [MCP quickstart](../mcp/getting-started.md) · [MCP configuration](../mcp/configuration.md)
- [Surface formatting](../layers/toolkit-formatting.md)
- [Bindings and schema loading](../layers/toolkit-bindings.md)
- [Packages and imports](../reference/packages.md)
- [Host Layers overview](../layers/index.md)
