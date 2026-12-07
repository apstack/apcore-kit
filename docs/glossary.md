---
description: "Single-page glossary of APCore Kit terminology — surfaces, modules, tools, skills, commands, display overlay, conformance corpus — cross-linked to the authoritative pages."
---

# Glossary

> **Type:** Reference. Runtime terms are defined normatively in the
> [apcore glossary](https://apcore.apstack.org/glossary/); this page covers the
> vocabulary that the Kit adds on top of Core.

## A

**Adapter** — See **Surface**.

**Annotation** — An optional behavioral hint on a module: `readonly`, `destructive`,
`idempotent`, `requires_approval`, `streaming`, `cacheable`, `paginated`,
`discoverable`, and others. Annotations never change execution; they change what a
surface *tells* the caller and which gate the pipeline opens. Defined by Core:
[apcore annotations](https://apcore.apstack.org/features/module-interface/#moduleannotations).

**`apcli`** — The reserved command group that holds the CLI's built-in commands
(`list`, `describe`, `validate`, `exec`, `init`, `health`, `usage`, `enable`, `disable`,
`reload`, `config`, `completion`, `describe-pipeline`). Business modules never live
under it. See [Built-in Command Group](cli/features/builtin-group.md).

**Agent Card** — The A2A discovery document served at
`/.well-known/agent-card.json` (with `/.well-known/agent.json` as an alias for 0.3
clients). It lists the agent's name, capabilities, security schemes, and skills. See
[Adapters](a2a/features/adapters.md).

## B

**Binding** — A declaration that maps a module ID to real code: a decorator, a class
attribute pair, or a `.binding.yaml` file. Bindings are how a directory of plain files
becomes a registry. See [Binding Loader](toolkit/features/binding-loader.md).

## C

**Canonical ID** — The dotted, lowercase identifier apcore accepts (`billing.refund`).
Directory discovery derives it from the file path, so the same layout produces the same
ID in Python, TypeScript, and Rust. See
[apcore ID normalization](https://apcore.apstack.org/features/id-normalization/).

**Conformance corpus** — The shared fixtures under [`conformance/`](https://github.com/apstack/apcore-kit/tree/main/conformance)
that all three SDKs must satisfy byte-for-byte where output is observable — module ID
derivation, Agent Cards, formatting, error mapping, and more. See
[Cross-SDK Conformance](toolkit/reference/conformance.md).

## D

**Display overlay** — The sparse `metadata["display"]` block that overrides
surface-facing names, descriptions, guidance, and tags per surface
(`display.mcp.alias`, `display.a2a.description`, `display.cli.group`, …) without
changing the module ID. See [Display Overlay](toolkit/features/display-overlay.md).

## E

**Executor** — The Core component that runs a module call through the governance
pipeline: validation, call-chain guard, ACL, approval, middleware, execute, and audit.
Surfaces call the executor; they never bypass it.

**Explorer** — The browser UI shipped with the MCP and A2A adapters for browsing
schemas and invoking tools or skills by hand. Enabled with `--explorer` or
`explorer: true`. See [MCP Explorer](mcp/features/explorer-ui.md) and
[A2A Explorer](a2a/features/explorer.md).

**Extension (MCP)** — A namespaced, optional capability advertised during
initialization. The MCP surface uses `org.apstack/management` to describe the
`system.*` management surface. See
[System Management Extension](mcp/features/system-management-extension.md).

## M

**Module** — A single callable capability: ID, description, input/output JSON Schemas,
annotations, and an `execute()` body. The unit every surface projects.

**Module ID** — See **Canonical ID**.

**Multi-round input** — An opt-in MCP mode where a tool call can request more input
from the client before dispatch. Recorded as a pending operation and finalized on the
next round. See [MCP Server Factory](mcp/features/mcp-server-factory.md#multi-round-input).

## O

**OpenAPI backend** — A mode where the adapter reads an OpenAPI 3.0/3.1 document and
turns each operation into a module whose execution proxies HTTP, so no apcore project
is needed. Available in MCP and A2A. See
[MCP OpenAPI Backend](mcp/features/openapi-backend.md) and
[A2A OpenAPI Backend](a2a/features/openapi-backend.md).

## R

**Registry** — The Core lookup table of registered modules that a surface reads and
projects. Changes to the registry can be reflected at runtime by the registry listener.

## S

**`ScannedModule`** — The Toolkit's portable description of a discovered capability
(ID, description, schemas, annotations, tags, target). Scanners produce it; writers
consume it. See [ScannedModule & BaseScanner](toolkit/features/scanning.md).

**Skill** — The A2A unit of capability. One apcore module projects to one skill, with
the module ID as the skill `id`. See [Adapters](a2a/features/adapters.md).

**Standalone mode** — CLI usage where `create_cli()` owns the process, the registry,
and argument parsing. The opposite of **embedded mode**, where a host application
pre-populates the registry and mounts the CLI. See
[Built-in Command Group](cli/features/builtin-group.md).

**Surface** — A protocol-specific projection of the registry: MCP, A2A, or CLI. Also
called an **adapter**. The Toolkit is not a surface — it has no transport.

## T

**Task** — The A2A unit of work. A message creates a task that moves through
`submitted`, `working`, `completed`, `failed`, `canceled`, or `input-required`, and can
emit status and artifact updates while it runs. See [Streaming](a2a/features/streaming.md).

**Tool** — The MCP unit of capability, described by an `inputSchema` and optional
output schema and annotations. One apcore module projects to one tool.

**Toolkit** — The metadata half of this repository: scanners, schema extraction,
display overlays, AI enhancement, writers, and byte-equivalent formatters. Used by the
adapters and by framework integrations. See [Toolkit overview](toolkit/index.md).

**Transport** — How a surface reaches its caller. MCP supports stdio, Streamable HTTP,
and SSE; A2A serves HTTP with SSE streaming; the CLI uses process arguments, stdin, and
exit codes.

## See also

- [How APCore Kit works](concepts.md) — the mental model behind these terms.
- [apcore glossary](https://apcore.apstack.org/glossary/) — runtime terms
  (ACL, approval, context, pipeline steps).
- [Troubleshooting & FAQ](troubleshooting.md) — when a term turns into an error message.
