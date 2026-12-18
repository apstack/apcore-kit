---
name: apcore-kit
description: >
  Assemble host and application runtimes around apcore 0.35 with apcore-kit 0.3
  in Python, TypeScript, or Rust. Use when working with config and YAML ACL,
  runtime (AsyncTaskManager, events, resilience, hot reload), ops, toolkit
  scanning/bindings/formatting, packs, create_app composition, MCP, A2A, or CLI
  surface adapters, or when choosing between Core and Kit and fixing package
  extras, Cargo features, or import paths. For pure Core modules, schemas, and
  governance contracts, use the apcore skill instead.
license: Apache-2.0
---

# APCore Kit 0.3

`apcore-kit` is the host/application engineering suite for the `apcore` runtime.
It re-exports the exact same Core SDK as `core` and adds opt-in host layers and
protocol surface adapters. It does not fork Core governance: every call through
a surface still runs the Core PEP pipeline.

## When to use this skill

- Choose between Core-only and Kit host assembly for a service or library.
- Install the right package extras, Cargo features, or TypeScript subpath
  exports.
- Configure YAML/ENV configuration, the official YAML ACL rule engine, runtime
  tasks/events/resilience, ops system modules, or toolkit discovery.
- Scan modules, extract OpenAPI metadata, format `ScannedModule` values, or
  synchronize generated `SKILL.md` files.
- Expose APCore modules through MCP, A2A, or CLI adapters.
- Migrate from pre-0.3 separate packages (`apcore-mcp`, `apcore-a2a`,
  `apcore-toolkit`, `apcore-cli`) or old `0.2.x` host layering.

Use the `apcore` skill instead for Core-only module definitions, schemas,
authorization/approval/audit contracts, or the fixed 11-step PEP pipeline.

## Package and version facts

- Current pairing: `apcore-kit` **0.3.x** with `apcore` **0.35.x**
  (`apcore>=0.35.0,<0.36`).
- One package per language: `apcore-kit` on PyPI, npm, and crates.io.
- Core is re-exported as the exact same runtime objects:
  - Python: `apcore_kit.core`
  - TypeScript: `apcore-kit/core`
  - Rust: `apcore_kit::core`
- Host layers: `config`, `runtime`, `ops`, `toolkit`, `packs`, and top-level
  `app`.
- Callable surfaces: `mcp`, `a2a`, `cli`.

```bash
# Python
pip install 'apcore-kit[mcp,a2a,cli]'

# TypeScript
npm install apcore-js apcore-kit

# Rust CLI binary (host features as needed)
cargo install apcore-kit --locked --features mcp-host,a2a-host,cli-host,openapi --bins
```

Check [`references/reference/packages.md`](references/reference/packages.md) for
the exact extras, Cargo features, subpath exports, and optional peers before
choosing an install command.

## Host layer responsibilities

| Layer | Responsibility |
| --- | --- |
| `config` | YAML/ENV configuration bus, official YAML ACL rule engine, typed extension declarations (rejects retired pipeline/middleware keys) |
| `runtime` | `AsyncTaskManager`, `EventEmitter`, resilience primitives, managed hot-reload drain |
| `ops` | In-memory `system.*` control modules, metrics/Prometheus rendering, `ContextLogger`, usage export |
| `toolkit` | `ScannedModule` scanners, OpenAPI extraction, display overlays, bindings/loaders, surface formatters |
| `packs` | Signed pure-data asset distribution, lifecycle, and release checks (Rust 0.3 defers Packs) |
| `app` | `create_app` / `createApp` / `AppBuilder` host composition over opted-in layers |

## Surfaces

| Surface | What it does |
| --- | --- |
| `mcp` | Serves modules as MCP tools (`stdio`, Streamable HTTP, SSE) and OpenAI tool formats |
| `a2a` | Serves modules as an A2A 1.0 agent with Agent Card skills, tasks, and streaming |
| `cli` | Projects modules into typed commands with approval gates, output formats, and exit codes |

## Non-negotiable Kit rules

1. **Do not move host layers into `apcore`.** YAML config, ACL rule engines,
   filesystem discovery, system modules, exporters, and protocol adapters belong
   in Kit or the host.
2. **Do not re-implement governance in a surface.** MCP, A2A, and CLI project
   metadata and transport calls; validation, authorization, approvals, and audit
   stay in Core's runtime pipeline.
3. **Keep Core and Kit version ranges paired.** Use overlapping ranges and one
   Core instance in the dependency graph; do not mix pre-0.35 Core with 0.3.x
   Kit.
4. **Respect install isolation.** TypeScript optional peers and Node-only
   `apcore-kit/packs`; Python extras; Rust Cargo features. Do not silently pull
   heavy protocol or YAML stacks into minimal installs.
5. **Zero-argument `create_app()` performs zero implicit ACL discovery, config
   reads, or automatic system-module registration.** Opt in explicitly.

## Retired or moved imports — do not use

- Retired separate package paths such as `apcore_mcp`, `apcore_a2a`,
  `apcore_toolkit`, `apcore_cli`, and `apcore-js/full`.
- Retired Core-style middleware/pipeline configuration (`Middleware`,
  `ExecutionStrategy`, `PipelineEngine`, `mcp.pipeline`, `LegacyConfig`).
- Host layers imported from `apcore`; import them from `apcore-kit` instead.

## Workflow

1. Read [`references/index.md`](references/index.md) and load only the pages
   needed for the task.
2. Decide whether the task is Core-only or requires host layers/surfaces.
3. Confirm the install extras/features and import paths from the packages
   reference.
4. Wire the smallest required layer or surface; keep all governance in Core.
5. Verify with the relevant SDK checks and `mkdocs build --strict` when docs
   change; regenerate references if a referenced page changed.

## Common mistakes

- Importing `Config`, `AsyncTaskManager`, `system.*`, or toolkit helpers from
  `apcore`.
- Treating MCP/A2A/CLI adapters as policy enforcement points.
- Adding a `0.2.x` `apcore-surfaces` import path or installing only Core while
  importing Kit layers.
- Generating per-module `SKILL.md` files with the toolkit formatter, then
  confusing them with this product-level Agent Skill.
- Editing generated reference snapshots by hand instead of `docs/` and running
  `scripts/gen_agent_assets.py`.

## References

- [Generated reference index](references/index.md) — offline snapshots of the
  selected canonical documentation pages.
- Canonical docs: <https://apcore-kit.apstack.org/>
- LLM documentation index: <https://apcore-kit.apstack.org/llms.txt>
- Per-surface full bundles: see the `llms-full.txt` links in that index
- Agent Skills discovery index:
  <https://apcore-kit.apstack.org/.well-known/agent-skills/index.json>
- Related Core skill:
  <https://apcore.apstack.org/.well-known/agent-skills/apcore/SKILL.md>
