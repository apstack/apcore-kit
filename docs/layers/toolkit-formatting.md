---
description: "APCore Kit surface formatting: to_markdown, format_schema, format_module, format_modules, format_csv/format_jsonl, style matrices, skill style, and byte-identical cross-SDK behavior."
---

# Surface Formatting

The Toolkit's formatting utilities render metadata for LLM context, agent skill files,
CLI tables, and structured interchange. They live in the shared Toolkit layer so
MCP, A2A, CLI, and `app` do not roll their own renderers.

## Public functions

| Function | Purpose |
| --- | --- |
| `to_markdown(data, ...)` | Generic dict-to-Markdown conversion with depth control and table heuristics |
| `format_schema(schema, *, style, max_depth=3)` | Render a JSON Schema as natural-language prose, a Markdown table, or JSON |
| `format_module(module, *, style, display=True)` | Render one `ScannedModule` for a target surface |
| `format_modules(modules, *, style, group_by=None, display=True)` | Render a sequence, optionally grouped by tag or module-ID prefix |
| `format_csv(rows)` / `format_jsonl(rows)` | Byte-aligned CSV and JSONL row formats |
| `format_view_model(modules)` / `modules_to_view_model(...)` | Byte-aligned TUI view model |

### Styles

`SchemaStyle`: `"prose"` (default), `"table"`, `"json"`.

`ModuleStyle`: `"markdown"` (default), `"skill"`, `"table-row"`, `"json"`.

| Module style | Consumer | Output |
| --- | --- | --- |
| `markdown` | LLM context, docs | Markdown sections: title, description, guidance, parameters, returns, behavior table, examples, tags |
| `skill` | Agent `SKILL.md` files | Same body as `markdown`, prefixed with minimal YAML frontmatter (`name`, `description` only) |
| `table-row` | CLI listings | Single pipe-separated row: module ID, alias, description, tags |
| `json` | Programmatic APIs | `module_to_dict`-style pass-through |

`style="skill"` emits only the vendor-neutral minimum accepted by Agent Skills
consumers (Anthropic/Claude, Gemini CLI, and related clients). It does not emit
vendor-specific frontmatter keys such as `allowed-tools` or `paths`; callers that
need vendor extensions must post-process the rendered bytes.

## Examples

=== "Python"

    ```python
    from apcore_kit.toolkit import (
        format_csv,
        format_jsonl,
        format_module,
        format_modules,
        format_schema,
        to_markdown,
    )

    md_for_llm = format_module(scanned_module, style="markdown")
    skill_text = format_module(scanned_module, style="skill")
    cli_row = format_module(scanned_module, style="table-row")
    api_dict = format_module(scanned_module, style="json")

    listing = format_modules(modules, style="markdown", group_by="tag")
    prose = format_schema(scanned_module.input_schema, style="prose")
    summary = to_markdown({"name": "Alice", "role": "admin"}, title="User")
    ```

=== "TypeScript"

    ```typescript
    import {
      formatCsv,
      formatJsonl,
      formatModule,
      formatModules,
      formatSchema,
      toMarkdown,
    } from "apcore-kit/toolkit";

    const mdForLlm = formatModule(scannedModule, { style: "markdown" });
    const skillText = formatModule(scannedModule, { style: "skill" });
    const cliRow = formatModule(scannedModule, { style: "table-row" });
    const apiObj = formatModule(scannedModule, { style: "json" });

    const listing = formatModules(modules, { style: "markdown", groupBy: "tag" });
    const prose = formatSchema(scannedModule.inputSchema, { style: "prose" });
    const summary = toMarkdown({ name: "Alice", role: "admin" }, { title: "User" });
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::{format_module, format_modules, GroupBy, MarkdownOptions, ModuleStyle, to_markdown};

    let skill_text = format_module(&scanned_module, ModuleStyle::Skill, true);
    let cli_row = format_module(&scanned_module, ModuleStyle::TableRow, true);
    let listing = format_modules(&modules, ModuleStyle::Markdown, Some(GroupBy::Tag), true);
    let summary = to_markdown(
        &serde_json::json!({"name": "Alice", "role": "admin"}),
        &MarkdownOptions { title: Some("User".into()), ..Default::default() },
    )?;
    ```

## Cross-SDK alignment rules

- **Annotations fact table**: for `markdown` and `skill`, only annotation fields that
  differ from `ModuleAnnotations` defaults are emitted; keys are lowercase
  `snake_case`, sorted alphabetically; booleans render as lowercase `true`/`false`;
  the free-form `extra` bag is skipped.
- **Schema prose/table**: deterministic property order and scalar rendering make
  `format_schema` and `format_module` byte-identical across Python, TypeScript, and
  Rust for the same fixture.
- **Display overlay**: `display=True` (default) honors `module.display` / resolved
  `metadata["display"]` for alias, description, guidance, and tags; pass
  `display=False` to render raw scanned values.
- **Invalid styles**: Python raises `ValueError`, TypeScript throws `Error`, and Rust
  uses typed enums (`ModuleStyle`, `SchemaStyle`, `GroupBy`) so invalid values are
  unrepresentable.
- **Errors and CSV/JSONL**: CSV follows RFC 4180 with canonical compact JSON cells and
  CRLF line endings; JSONL uses canonical compact JSON with LF. `format_jsonl`
  renders `NaN`/`Infinity` as `null`.

## Relationship to Agent Skills

`format_module(..., style="skill")` and `format_modules(...)` are for generating
per-module `SKILL.md` files from a user's scanned `Registry`. They are separate from
the product-level **APCore Kit Agent Skill** described in
[Agent Skills](../skills.md), which is a hand-authored entry point with generated
documentation references.

## Related pages

- [Toolkit overview](../toolkit/index.md) · [Toolkit quickstart](../toolkit/getting-started.md)
- [Display overlay](toolkit-display-overlay.md)
- [Output writers and HTTP proxy](toolkit-writers.md)
- [Host Layers overview](index.md)
