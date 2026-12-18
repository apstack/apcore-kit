---
description: "Install the APCore Kit Agent Skill or discover it through the standard /.well-known/agent-skills/ endpoint, with references generated from these docs."
---

# Agent Skills

APCore Kit ships an [Agent Skills](https://agentskills.io/specification)
package for AI coding agents. It is organized around the current unified SDK
structure: the Core re-export, shared host layers (`config`, `runtime`, `ops`,
`toolkit`, `packs`, `app`), their shared seams, and the `mcp`, `a2a`, and `cli`
surfaces. References are generated from these canonical docs. For Core-only
modules, schemas, and governance, install the
[APCore skill](https://apcore.apstack.org/skills/) as well.

## Discover and download

The site publishes the standard Agent Skills discovery index:

- [Discovery index](https://apcore-kit.apstack.org/.well-known/agent-skills/index.json)
  — `$schema` version `0.2.0`, archive URL, and SHA-256 digest
- [Skill archive](https://apcore-kit.apstack.org/.well-known/agent-skills/apcore-kit.tar.gz)
  — `SKILL.md` and `references/` at the archive root
- [SKILL.md](https://apcore-kit.apstack.org/.well-known/agent-skills/apcore-kit/SKILL.md)
  — direct raw entry point
- [Reference index](https://apcore-kit.apstack.org/.well-known/agent-skills/apcore-kit/references/index.md)
  — offline snapshots of the selected canonical docs pages

## Install for an agent

Install the archive into the skill directory your agent reads. The
`.agents/skills/` convention is shared across clients; Claude Code also reads
`.claude/skills/`.

```bash
mkdir -p .agents/skills/apcore-kit
curl -fsSL https://apcore-kit.apstack.org/.well-known/agent-skills/apcore-kit.tar.gz \
  | tar -xz -C .agents/skills/apcore-kit
```

For Claude Code's project-local directory:

```bash
mkdir -p .claude/skills/apcore-kit
curl -fsSL https://apcore-kit.apstack.org/.well-known/agent-skills/apcore-kit.tar.gz \
  | tar -xz -C .claude/skills/apcore-kit
```

The source tree also contains the skill at
[`skills/apcore-kit/`](https://github.com/apstack/apcore-kit/tree/main/skills/apcore-kit)
in this repository.

## How it stays in sync

- `docs/` is the single source of truth for technical facts.
- `skills/apcore-kit/SKILL.md` is hand-authored and intentionally short:
  triggers, current layer/surface map, shared seams, guardrails, and workflow.
- `skills/apcore-kit/references/` is **generated** from the canonical docs pages
  listed in `skills/apcore-kit/skill.yaml`. Do not edit generated files by hand.
- CI runs `python scripts/gen_agent_assets.py --check` and fails if any
  reference snapshot is stale.
- Full documentation remains available through [llms.txt](https://apcore-kit.apstack.org/llms.txt)
  and the per-surface `llms-full.txt` bundles. Documentation is delivered as
  static files; no documentation MCP server is required.

Note that `toolkit.format_module(..., style="skill")` and CLI skill sync
generate per-module `SKILL.md` files from your own APCore Registry. They are a
different artifact from this product-level Agent Skill.
