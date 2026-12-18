---
description: "What the Toolkit does and does not do: a shared adapter utility library, not a CLI-tool scanner and not apcore itself."
---

# Scope & Boundaries

This document defines what the Toolkit **does** and **does not do**, to guide contributors and downstream projects.

## What the Toolkit Is

A **shared utility library** for framework-specific adapters (e.g., `django-apcore`, `flask-apcore`, `fastapi-apcore`). It extracts duplicated, framework-agnostic logic into a single package available in Python, TypeScript, and Rust.

**Core responsibilities:**

| Responsibility | Description |
|---------------|-------------|
| **Scanning abstractions** | `BaseScanner` ABC, filtering, deduplication, behavioral inference |
| **Schema extraction** | OpenAPI parsing, Pydantic/Zod model flattening |
| **Output generation** | Writers for YAML bindings, source code wrappers, and direct Registry registration |
| **Output verification** | Pluggable `Verifier` protocol for validating written artifacts are well-formed |
| **AI metadata enhancement** | `Enhancer` protocol with built-in `AIEnhancer`; enrichment for missing descriptions, annotations, and schemas |
| **Formatting** | Data-to-Markdown conversion for AI-perceivable documentation, schema description enrichment |

## What the Toolkit Is NOT

### Not a CLI Tool Scanner

Scanning CLI tools (parsing `--help`, man pages, subcommand trees) is a **fundamentally different problem domain** from scanning web framework code:

| Dimension | Web Framework Scanning (toolkit) | CLI Tool Scanning |
|-----------|----------------------------------|-------------------|
| **Input source** | Python/TS source code with importable routes | Binary executables, shell commands |
| **Discovery** | Import framework objects, inspect decorators | Parse `--help` text, man pages |
| **Schema inference** | Type annotations, Pydantic models, OpenAPI specs | Flag/argument text parsing, heuristics |
| **Dependencies** | Can `import` the target code | Target may be a compiled binary |
| **Complexity** | BaseScanner + a few hundred lines per adapter | Requires per-tool adapters with deep domain knowledge |
| **Users** | Framework adapter developers | Automation engineers, AI agent developers |

CLI tool scanning should live in a **separate project** that:

- Consumes the Toolkit's `BaseScanner` and Writer classes as building blocks.
- Owns the CLI-specific parsing, heuristics, and per-tool adapter logic.
- Can grow independently without bloating the toolkit.

!!! info "Reference: CLI-Anything"
    The [CLI-Anything](https://github.com/HKUDS/CLI-Anything) project demonstrates the scale of CLI tool adaptation: 10 software adapters, 30K+ lines of production code, and a 622-line methodology SOP (HARNESS.md). This validates the decision to keep CLI scanning as a separate project.

### Not apcore Itself

The Toolkit does **not** modify or extend:

- The Module protocol, ModuleAnnotations, or Registry (defined by `apcore`)
- The Executor pipeline, ACL, or middleware system
- Schema validation or multi-format export (already in `apcore-python`)
- Parameter constraints (min/max/default) — these are already supported via Pydantic `Field()` in `apcore-python`

The toolkit's job is to **extract** metadata from existing code and **produce** artifacts that apcore can consume. It does not change how apcore consumes them.

!!! info "0.3.0 (Target) transition note: Deduplicated `BindingLoader`, Shared `openai_strict`, and File-Based `SchemaLoader`"
    In **`apcore-kit 0.3.0`** (paired with **`apcore 0.35.0`**), `apcore` becomes 100% pure in-memory with zero filesystem I/O. Accordingly, `apcore-kit/toolkit` absorbs and deduplicates Core's `BindingLoader` (exposing both a metadata-only `ScannedModule` entry point — the sole bridge used by `packs` while holding a snapshot lease — and a trusted direct `Registry` registration entry point), owns the lightweight shared `openai_strict` schema validator (shared by `BindingLoader` and `mcp` converters with zero MCP dependency), file-based `SchemaLoader` and `FileRefResolver` (handing loaded docs to Core for cycle/depth enforcement), minimal directory discovery, and TypeScript `compiler` / `node-api`. Full-stack host composition (`create_app`) moves to the explicit top-level `app` entry point, `prometheus-server` remains strictly callback-based (zero `ops` import), and `apcore-kit/toolkit/browser` stays strictly Node- and YAML-free. See the [Kit 0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md) and [Core 0.35 & Kit 0.3 Migration Guide](../migration/core-0.35-kit-0.3.md).

### Not a Workflow Engine

Orchestration and multi-agent coordination belong to a workflow orchestration host, not the toolkit.

**Clarification on "token management" (amended 2026-09-08).** This sentence
previously read "Orchestration, token management, and multi-agent
coordination", which was ambiguous because an orchestration host may own two
different things the phrase can mean: LLM context-token *budgeting*
(`TokenBudget` / `BudgetManager`, cost governance) and a service JWT issuance
and verification CLI surface. Neither is what a credential-acquisition client
does. The boundary the toolkit holds is:

| Concern | Owner |
|---|---|
| LLM context-token budgets, cost governance, model downgrade chains | Host workflow / orchestration engine |
| Issuing and verifying a host application's own service JWTs | Host application / orchestration engine |
| Acquiring an OAuth credential from a third-party authorization server, and keeping it fresh, so a toolkit-produced artifact can call an authenticated API | **Toolkit** |
| Turning a validated token into an `Identity` with roles and claims | `apcore` and its server-side adapters |

The third row is admitted deliberately, and it is narrow: the toolkit already
ships `HTTPProxyRegistryWriter` with an `auth_header_factory` seam and has no
way to fill it. A capability that produces the credential that seam consumes
sits inside the toolkit's existing remit — "produce artifacts that apcore can
consume" — rather than beside it. It remains **not** a general OAuth library
(see [`features/device-auth.md`](../layers/toolkit-device-auth.md) Non-Goals) and **not**
an authorization server.

### Not a Stateful Asset or Pack Distribution Engine

The Toolkit's boundary is deliberately frozen to stateless metadata extraction, formatting, and thin adapters (such as `BindingLoader`, `HTTPProxyRegistryWriter`, and remote capability routing). Capabilities that require independent persistent state machines, cryptographic verification, local digest-addressed storage, or process locks — such as signed pure-data pack distribution — live in dedicated opt-in capability sub-packages (Track C) rather than the base Toolkit.

See [Packs Scope & Boundaries](../packs/scope.md) for the three-track sub-package governance rules and how `packs` composes with `toolkit`'s `BindingLoader`.

## Relationship to Other Projects

```
┌─────────────────────────────────────────────────────────┐
│                    apcore (spec + SDK)                   │
│  Module protocol · Registry · Executor · Schema system  │
└──────────────────────────┬──────────────────────────────┘
                           │ consumes artifacts from
          ┌────────────────┼────────────────┐
          │                │                │
   ┌──────┴──────┐  ┌─────┴──────┐  ┌──────┴──────┐
   │ django-apcore│  │flask-apcore│  │  ...        │
   │ (adapter)   │  │ (adapter)  │  │ (adapter)   │
   └──────┬──────┘  └─────┬──────┘  └──────┬──────┘
          │                │                │
          └────────────────┼────────────────┘
                           │ all use shared logic from
                ┌──────────┴──────────┐
                │       Toolkit       │
                │BaseScanner · Writers│
                │  Schema utils · AI  │
                └─────────────────────┘
```

## Guiding Principles

1. **Stay framework-agnostic.** No imports from Django, Flask, FastAPI, Express, or NestJS.
2. **Stay lightweight.** The toolkit is a library, not an application. No CLI entry points, no daemon processes.
3. **Produce, don't consume.** Generate artifacts (YAML, Python, Registry entries) for apcore. Don't run the Executor or manage module lifecycle.
4. **Cross-language parity.** Every feature documented here must be implementable in Python, TypeScript, and Rust. If a feature is language-specific (e.g., Pydantic flattening in Python, proc macros in Rust), it belongs in the adapter or is called out explicitly in the feature spec; it must not live in the toolkit as an unannounced asymmetry.
