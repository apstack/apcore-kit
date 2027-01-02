<div align="center">
  <img src="./assets/apcore-toolkit-logo.svg" alt="Toolkit logo" width="200"/>
</div>

# Toolkit

**The shared metadata and authoring layer of APCore Kit: scan capabilities,
normalise them into `ScannedModule` values, and render or register them for any
surface.**

The Toolkit is a library, not a protocol server, and it lives inside the unified
`apcore-kit` package. It is the shared layer that `app`, MCP, A2A, CLI, and
framework integrations use to answer one question: *what capabilities exist, and
how should each one be described to a caller?* If you are building your own
adapter, start here instead of reimplementing scanners and formatters.

**Use the Toolkit when** you need metadata work — scanning a framework's routes,
turning an OpenAPI document into modules, generating bindings, or producing
identical bytes in several languages. **Use a surface instead** when you need a
transport. See [Choose your surface](../choose-surface.md) and the
[layered architecture specification](../spec/0.3-layer-architecture.md).

---

## Install

=== "Python"

    ```bash
    pip install 'apcore-kit[toolkit]'
    ```

    Requires Python 3.11+ and Core 0.35.0. The base `apcore-kit` install contains
    only the Core re-export; `[toolkit]` adds the Toolkit and its `config`/YAML
    dependencies (`PyYAML`, `pydantic`). Add `[mcp]`, `[a2a]`, or `[cli]` for
    caller surfaces, or `[app]` for host composition.

=== "TypeScript"

    ```bash
    npm install apcore-kit
    ```

    Requires Node.js 20.10+ and `apcore-js` 0.35.0. The package root re-exports
    the Toolkit, and browser or worker code should import from
    `apcore-kit/toolkit/browser`. Optional peers enable individual Toolkit
    features; see [Packages and imports](../reference/packages.md).

=== "Rust"

    ```toml
    [dependencies]
    apcore-kit = { version = "0.4", features = ["toolkit"] }
    ```

    Requires Rust 1.88+ and Core 0.35.0. The base crate enables no optional layers
    (`default = []`); enable `toolkit`, then opt into `http-proxy` for
    `HTTPProxyRegistryWriter`, `device-auth` for the device authorization client,
    and `prometheus-server` for the metrics listener.

---

## Quick example

Subclass `BaseScanner` and return `ScannedModule` values. Everything downstream — YAML
bindings, wrapper code, registry registration, Markdown — consumes that list.

=== "Python"

    ```python
    from apcore_kit.toolkit import BaseScanner, ScannedModule

    class MyScanner(BaseScanner):
        def scan(self, **kwargs):
            return [
                ScannedModule(
                    module_id="users.get_user",
                    description="Get a user by ID",
                    input_schema={"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]},
                    output_schema={"type": "object", "properties": {"name": {"type": "string"}}},
                    target="myapp.views:get_user",
                )
            ]

        def get_source_name(self):
            return "my-framework"

    modules = MyScanner().scan()
    ```

=== "TypeScript"

    ```typescript
    import { BaseScanner, ScannedModule, createScannedModule } from "apcore-kit/toolkit";

    class MyScanner extends BaseScanner {
      scan(): ScannedModule[] {
        return [
          createScannedModule({
            moduleId: "users.get_user",
            description: "Get a user by ID",
            inputSchema: { type: "object", properties: { id: { type: "integer" } }, required: ["id"] },
            outputSchema: { type: "object", properties: { name: { type: "string" } } },
            target: "myapp/views:get_user",
          }),
        ];
      }

      getSourceName(): string {
        return "my-framework";
      }
    }

    const modules = new MyScanner().scan();
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::{BaseScanner, ScannedModule};
    use async_trait::async_trait;
    use serde_json::json;

    struct MyScanner;

    #[async_trait]
    impl BaseScanner<()> for MyScanner {
        // A scanner that cannot fail says so; one that can names its error type.
        type Error = std::convert::Infallible;

        async fn scan(&self, _app: &()) -> Result<Vec<ScannedModule>, Self::Error> {
            Ok(vec![
                ScannedModule::new(
                    "users.get_user".into(),
                    "Get a user by ID".into(),
                    json!({"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]}),
                    json!({"type": "object", "properties": {"name": {"type": "string"}}}),
                    vec!["users".into()],
                    "myapp:get_user".into(),
                )
            ])
        }
        fn source_name(&self) -> &str { "my-framework" }
    }
    ```

From there, pick an output:

| Output | Component | Use when |
| --- | --- | --- |
| `.binding.yaml` files | `YAMLWriter` / `BindingLoader` | You want declarative modules loaded by Core |
| Python / TypeScript / Rust wrappers | `PythonWriter`, `TypeScriptWriter`, `RustWriter` | You want generated code in your repository |
| Direct registration | `RegistryWriter` | You already own the process |
| HTTP proxy modules | `HTTPProxyRegistryWriter` | The capability is a remote HTTP API |
| Markdown / SKILL.md / CSV / JSONL / TUI view model | `format_*`, `modules_to_view_model` | You need identical bytes across SDKs |

The [Toolkit quickstart](getting-started.md) walks through each one.

---

## Core modules

| Module | Description |
| --- | --- |
| `ScannedModule` | Canonical model for a discovered capability |
| `BaseScanner` | Abstract base/trait for framework scanners |
| `YAMLWriter` | Generates `.binding.yaml` files for `apcore.BindingLoader` |
| `BindingLoader` | Parses `.binding.yaml` files back into `ScannedModule` values (the pure-data inverse of `YAMLWriter`); loose/strict modes, caller-supplied `pattern` honouring apcore's `bindings.pattern`, round-trip with `display`, `annotations`, and `metadata` |
| `PythonWriter` | Generates `@module`-decorated Python wrapper files |
| `TypeScriptWriter` | Generates `@module`-decorated TypeScript wrapper files |
| `RustWriter` | Rust only: generates a `.rs` handler stub per module |
| `RegistryWriter` | Registers modules directly into an `apcore.Registry` |
| `HTTPProxyRegistryWriter` | Registers HTTP proxy modules that forward to a running API (Rust needs the `http-proxy` feature) |
| `DisplayResolver` | Resolves the sparse `display` overlay into `metadata["display"]` |
| `ConventionScanner` | Scans a `commands/` directory of plain Python functions into modules (Python only) |
| `OpenAPIScanner` / `derive_module_id` / `load_spec` | Turns an OpenAPI 3.0/3.1 document into one `ScannedModule` per operation, with identical IDs across SDKs |
| `enrich_schema_descriptions` | Merges docstring parameter descriptions into JSON Schema properties |
| `Enhancer` / `AIEnhancer` | Pluggable metadata enrichment and its built-in implementation |
| `WriteResult` / `WriteError` | Writer outcome type and error |
| `Verifier` / `VerifyResult` | Pluggable output verification |
| `to_markdown`, `format_module(s)`, `format_csv`, `format_jsonl` | Portable presentation contracts |
| `TuiViewModel` / `modules_to_view_model` / `format_view_model` | Byte-equivalent module-list view shape for table renderers |

### Language availability

Most components ship in all three SDKs. The deliberate exception is the convention
scanner, which depends on Python-specific introspection.

| Component | Python | TypeScript | Rust | Why |
| --- | --- | --- | --- | --- |
| `BaseScanner` | ✅ | ✅ | ✅ | Generic framework-scanner abstraction |
| `ConventionScanner` | ✅ | ❌ | ❌ | Walks `commands/` for public functions, then infers schemas from type annotations and descriptions from docstrings. TypeScript has no `importlib` equivalent; Rust framework adapters (`axum-apcore`, `actix-apcore`) own their own scanners. |
| `RustWriter` | ❌ | ❌ | ✅ | Generates Rust handler stubs; no equivalent output in the other languages |

**TypeScript replacement for convention scanning**: declare endpoint metadata in
`.binding.yaml` and load it with `BindingLoader`. Framework-specific adapters (Express,
Fastify, Hono) should implement `BaseScanner` against their native route registry.

---

## Verify JSON output files

Kit 0.4.0 adds `JSONVerifier::with_schema` in Rust and aligns schema-aware verification across the three SDKs.

`JSONVerifier` checks JSON syntax by default. Pass an object schema to verify a
file against the same local JSON Schema rules used for
[MCP structured output](../mcp/configuration.md#structured-output-validation).
The examples accept `{"count": 3}` and reject `{"count": "3"}`. The verifier
does not modify the file.

=== "Python"

    Install `apcore-kit[toolkit,json-schema]` to enable schema checks.

    ```python
    from apcore_kit.toolkit import JSONVerifier

    schema = {"type": "object", "required": ["count"], "properties": {"count": {"type": "integer"}}}
    result = JSONVerifier(schema).verify("report.json", "report.build")
    ```

=== "TypeScript"

    Install the optional `ajv` 8 peer for schema checks. This file verifier
    runs in Node.js.

    ```typescript
    import { JSONVerifier } from "apcore-kit/toolkit";

    const schema = { type: "object", required: ["count"], properties: { count: { type: "integer" } } };
    const result = new JSONVerifier(schema).verify("report.json", "report.build");
    ```

=== "Rust"

    The `toolkit` feature includes schema checks. Use `JSONVerifier::new()` for
    syntax checks or `JSONVerifier::with_schema` to obtain a schema-aware verifier.

    ```rust
    use apcore_kit::toolkit::{JSONVerifier, Verifier};
    use serde_json::json;

    let schema = json!({"type": "object", "required": ["count"], "properties": {"count": {"type": "integer"}}});
    let result = JSONVerifier::with_schema(schema).verify("report.json", "report.build");
    ```

## Byte-equivalent formats

`format_csv` and `format_jsonl` emit identical bytes in Python, TypeScript, and Rust. All
adapters delegate to them rather than reimplementing, and the shared fixtures
`conformance/toolkit/fixtures/format_csv.json` and `format_jsonl.json` are run by every
SDK.

=== "Python"

    ```python
    from apcore_kit.toolkit import format_csv, format_jsonl

    rows = [
        {"sn": 1, "title": "First", "score": 78},
        {"sn": 2, "title": "Second", "score": 82, "description": "later-only field"},
    ]
    print(format_csv(rows))
    # sn,title,score,description\r\n
    # 1,First,78,\r\n
    # 2,Second,82,later-only field\r\n
    ```

=== "TypeScript"

    ```typescript
    import { formatCsv, formatJsonl } from "apcore-kit/toolkit";

    const rows = [
      { sn: 1, title: "First", score: 78 },
      { sn: 2, title: "Second", score: 82, description: "later-only field" },
    ];
    process.stdout.write(formatCsv(rows));
    ```

=== "Rust"

    ```rust
    use apcore_kit::toolkit::format_csv;
    use serde_json::{json, Map, Value};

    let rows: Vec<Map<String, Value>> = vec![
        json!({"sn": 1, "title": "First", "score": 78}).as_object().unwrap().clone(),
        json!({"sn": 2, "title": "Second", "score": 82, "description": "later-only field"})
            .as_object().unwrap().clone(),
    ];
    print!("{}", format_csv(&rows, false));
    ```

Contract guarantees:

- **CSV header = union of keys across all rows**, in insertion order. A missing key
  emits an empty cell, so heterogeneous rows never lose data.
- **Nested values = canonical compact JSON** inside the cell — no Python `repr`, no
  `[object Object]`.
- **RFC 4180 CRLF** for CSV; **LF** for JSONL.
- **Whole-number floats render as integers**; `NaN`/`Infinity` become an empty cell or
  `null`.
- **Insertion-order keys** in JSONL.
- **Optional UTF-8 BOM** on CSV (`bom=True`) for spreadsheet tools; off by default.

YAML byte-equivalence is intentionally out of scope: each language's YAML library emits
different styles for the same input.

### Who owns which format

| Format | Owner | Reason |
| --- | --- | --- |
| `json` | each consumer | Single-language stdlib; no cross-SDK byte requirement |
| `table` | each consumer | Terminal renderer specific (`rich`, `cli-table3`, `comfy-table`) |
| `yaml` | each consumer | Deferred, see above |
| `csv` | **Toolkit** (`format_csv`) | RFC 4180 + canonical JSON cells + CRLF |
| `jsonl` | **Toolkit** (`format_jsonl`) | Canonical compact JSON + LF + `NaN` → `null` |
| `markdown` | **Toolkit** (`format_module(s)`) | LLM-ready prose with prompt-injection guards |
| `skill` | **Toolkit** (`format_module(s)`) | Markdown body plus vendor-neutral YAML frontmatter |

**Rule for contributors adding a format**: ask whether a Python consumer and a Rust
consumer must produce identical bytes. If yes, implement it in the Toolkit and add a
fixture under `conformance/toolkit/fixtures/`. If no, it belongs in the consuming
program.

---

## Version compatibility

APCore Kit `0.4.2` accepts Core `>=0.35.0,<0.36` in Python, TypeScript, and Rust. Each language package is versioned independently, and the Toolkit in each language
ships inside that package. See [Packages and imports](../reference/packages.md) and
[Upgrade to the unified SDK](../migration/unified-sdk.md).

## Documentation map

| I want to… | Read |
| --- | --- |
| Build a scanner and write outputs | [Toolkit quickstart](getting-started.md) |
| Know what belongs here and what does not | [Scope & Boundaries](scope.md) |
| Filesystem discovery, module IDs, and scanning rules | [Toolkit Discovery Specification](../spec/toolkit-discovery.md) |
| External `.binding.yaml` bindings and target resolution | [Toolkit Binding Loader Specification](../spec/toolkit-bindings.md) |
| Shared `openai_strict` schema compatibility | [Toolkit Binding Loader Specification](../spec/toolkit-bindings.md) |
| Fill metadata gaps with a local model | [AI Enhancement](ai-enhancement.md) |
| Packages, extras, features, and import paths | [Packages and imports](../reference/packages.md) |
| Layer boundaries and shared seams | [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) |
| Check cross-SDK guarantees | [Cross-SDK Conformance](reference/conformance.md) |

## Related

| Project | Description |
| --- | --- |
| [apcore](https://apcore.apstack.org/) | Runtime, specification, and SDKs |
| [MCP](../mcp/index.md) | MCP and OpenAI tools built on the Toolkit |
| [A2A](../a2a/index.md) | A2A adapter built on the Toolkit |
| [CLI](../cli/index.md) | CLI adapter built on the Toolkit |
| [apcore-skills](https://github.com/apstack/apcore-skills) | Official developer Agent Skills (onboarding inspection and metadata refinement) |

## License

Apache-2.0. See the [LICENSE](https://github.com/apstack/apcore-kit/blob/main/LICENSE).
