---
description: "Mental model for APCore Kit: the Core re-export, shared host layers (config, runtime, ops, toolkit, packs, app), and the MCP, A2A, and CLI surfaces."
---

# How APCore Kit works

Read this page once before you start coding. It explains the vocabulary the rest of
the documentation uses, and the one rule that explains most design decisions in this
project: **every surface projects the same module metadata, and every call still goes
through the runtime.**

If you already know [apcore Core Concepts](https://apcore.apstack.org/concepts/), the
short version is: Core defines and governs capabilities; the Kit's surfaces describe
those capabilities to a protocol and route calls back into Core.

## The layered runtime

`apcore-kit` is one unified package per language, not a collection of separate adapter
packages. Its layers depend only downward toward Core; surfaces are thin projections
over the same runtime:

```
┌─────────────────────────────────────────────────────────────┐
│  Callers                                                    │
│  MCP clients · A2A agents · shells/CI · application code    │
└───────────────┬──────────────────────┬──────────────────────┘
                │  protocol            │  argv / call
┌───────────────▼──────────────────────▼──────────────────────┐
│  Caller surfaces: mcp · a2a · cli                            │
│  (projection + transport + protocol error mapping)           │
├─────────────────────────────────────────────────────────────┤
│  Optional host layers                                        │
│  app — explicit composition of config + runtime + ops + toolkit │
│  toolkit — shared metadata: scanning, bindings, formatting   │
│  ops — system.* modules, metrics, logging, usage export      │
│  runtime — async tasks, in-memory events, resilience, reload │
│  config — YAML/ENV Config Bus and official ACL rule engine   │
│  packs — signed pure-data asset distribution (opt-in Track C)│
├─────────────────────────────────────────────────────────────┤
│  core — exact re-export of apcore (pure-memory, zero-I/O)    │
└───────────────┬─────────────────────────────────────────────┘
                │  Executor.call / Executor.stream
┌───────────────▼─────────────────────────────────────────────┐
│  apcore runtime — one dependency, one fixed PEP pipeline     │
│  Registry · schema validation · identity · approval · audit  │
└─────────────────────────────────────────────────────────────┘
```

The Toolkit is the shared metadata layer used by `app` and all three surfaces; the
other host layers are shared through explicit, acyclic dependencies (`toolkit` may use
`config`; `ops` may use `config` and `runtime`; `app` composes all four). `mcp`, `a2a`,
and `cli` must not depend on `app` or on each other, and every call still goes through
Core's governed pipeline.

See the [APCore Kit 0.3 Layered Architecture Specification](spec/0.3-layer-architecture.md),
the [Packages and imports reference](reference/packages.md), and the
[Core 0.35 & Kit 0.3 Migration Guide](migration/core-0.35-kit-0.3.md). Pages marked
**Historical 0.2.x reference** describe the retired pre-0.3 package split and are kept
only for migration context.

## The vocabulary you need

| Term | What it is | Where it lives |
| --- | --- | --- |
| **Module** | One callable capability with an ID, a description, input/output JSON Schemas, behavior annotations, and an `execute()` body | Your application, via apcore |
| **Registry** | The lookup table of modules the application has registered | apcore runtime |
| **Executor** | The component that runs a module call through the governance pipeline | apcore runtime |
| **Surface** (or adapter) | A protocol-specific projection of the registry: MCP tools, A2A skills, or CLI commands | `apcore-kit` surfaces |
| **Host layer** | Shared runtime/authoring services: `config`, `runtime`, `ops`, `toolkit`, `packs`, or explicit `app` composition | `apcore-kit` layers |

A **surface** is sometimes called an **adapter** in the docs; the words are
interchangeable. "Surface" emphasizes the caller-facing view, "adapter" emphasizes
that it translates between two protocols.

## What a surface actually does

A surface performs three jobs, and deliberately no fourth:

1. **Project** — convert apcore metadata into the target protocol's shape (an MCP
   tool descriptor, an A2A Agent Card skill, a CLI option set).
2. **Transport** — serve that shape over the protocol (stdio/HTTP, JSON-RPC/SSE,
   process arguments and exit codes).
3. **Translate errors** — turn runtime failures into protocol-appropriate responses,
   including AI-readable guidance where the protocol supports it.

It does **not** re-implement governance. Validation, identity, ACL checks, approval
gates, and audit all run inside Core, so a call arriving over MCP has exactly the same
constraints as the same call made from application code.

| apcore concept | MCP | A2A | CLI |
| --- | --- | --- | --- |
| `module_id` | Tool name (dotted, verbatim) | Skill `id` | Command path |
| `description` | Tool description | Skill description | Command help |
| `input_schema` | `inputSchema` | Skill input modes/schemas | Typed flags and arguments |
| `output_schema` | Structured result / artifact | Artifact | Rendered output (`json`, `table`, …) |
| `annotations` | `ToolAnnotations` hints | Capability hints | Approval gate, `--dry-run`, `--trace` |
| `metadata.display` | Tool aliases and descriptions | Skill aliases and descriptions | Command names, groups, summaries |

`metadata.display` is the **display overlay**: a sparse block of per-surface naming
and wording that lets one module present differently to each caller without changing
its identity. See [Display Overlay](layers/toolkit-display-overlay.md).

## Two ways in, one way through

Every adapter accepts a backend and then projects it:

```text
extensions directory ──▶ Registry ──▶ Executor ──▶ surface
OpenAPI 3.0/3.1 doc ──▶ ScannedModule list ──▶ Registry ──▶ Executor ──▶ surface
```

- **Native modules** — you wrote them with apcore (decorator, class, or YAML binding).
  Point the adapter at the extensions directory, or hand it a `Registry`/`Executor`
  you already built.
- **OpenAPI backends** — you only have an API description. The adapter scans the
  document into modules whose `execute()` proxies HTTP, so no apcore project is
  required on the far side. This is opt-in because an OpenAPI document describes
  *shape*, not *consequences* — review the safety notes in
  [MCP OpenAPI Backend](layers/toolkit-openapi.md) and
  [A2A OpenAPI Backend](layers/toolkit-openapi.md) before exposing write
  operations.

## Three languages, one contract

Python, TypeScript, and Rust each ship the Toolkit and all three adapters from a single
package per language. Where two consumers can observe the bytes — module IDs, Markdown,
CSV/JSONL, TUI view models, Agent Cards — behaviour is pinned by a shared conformance
corpus so the languages cannot drift apart.

That means:

- A module ID derived from the same directory layout is identical in all three SDKs.
- The same module formats to the same Markdown, CSV, and JSONL bytes.
- Error codes and exit codes follow one table.

See [Cross-SDK Conformance](toolkit/reference/conformance.md).

### Exact numeric values

For integer and decimal values that must survive transport without rounding, use
a JSON string with the Core `x-apcore-exact` assertion. For example, the following
field accepts `"9.99"` and rejects `9.99`, `"9.9"` and `"10.00"`.

```json
{
  "type": "string",
  "format": "decimal",
  "x-apcore-exact": {
    "version": 1,
    "precision": 5,
    "scale": 2,
    "scaleMode": "fixed",
    "maximum": "9.99"
  }
}
```

For a field named `amount`, the example above gives these results.

| JSON input | Result |
| --- | --- |
| `{"amount":"1.20"}` | Accepted with the trailing zero intact |
| `{"amount":1.20}` | Rejected because the value is a JSON number |
| `{"amount":"1.2"}` | Rejected because fixed scale requires two fractional digits |
| `{"amount":"10.00"}` | Rejected because the upper bound is `"9.99"` |

With `scaleMode: "max"`, both `"1.2"` and `"1.20"` pass and retain their
original spelling. For large IDs use `format: int64` with
`"x-apcore-exact": {"version": 1}`. For larger integers use `format: bigint`
and include `precision` from 1 to 4096. Always quote the value at its source.
Converting a rounded number back to a string cannot recover lost digits.

See the [Core schema guide](https://apcore.apstack.org/guides/schema-definition/#36-exact-numeric-strings)
for a complete schema and capability checks in all three languages.

Core 0.35.1 adds this capability. Core 0.35.0 remains supported for unmarked modules.
CLI, MCP and A2A require a Core runtime that enforces `exact-numbers/v1` when
either the input or output schema declares the assertion. Kit checks the runtime
with isolated examples. An unsupported replacement leaves the previous generation
available. A `format` alone does not opt a module into this contract.

Send the original string through every surface. Each normalizer must preserve
the entire input of a marked module because other fields can select a schema
branch. For nullable CLI enums, supply a JSON document through `--input` to
distinguish a JSON null from a string or a missing field. The TypeScript
`kit-preflight-1` compiler rejects marked schemas. Use Core validation for them.

## Where to go next

<div class="grid cards" markdown>

-   :material-compass-outline:{ .lg .middle } **Pick a surface**

    ---

    Match the caller you need to support to the adapter that serves it.

    [:octicons-arrow-right-24: Choose your surface](choose-surface.md)

-   :material-rocket-launch-outline:{ .lg .middle } **Install and verify**

    ---

    Install the SDK for your language and run a first command against real modules.

    [:octicons-arrow-right-24: Install and first run](getting-started.md)

-   :material-book-alphabet:{ .lg .middle } **Look up a term**

    ---

    One page for every protocol and runtime word used in these docs.

    [:octicons-arrow-right-24: Glossary](glossary.md)

</div>
