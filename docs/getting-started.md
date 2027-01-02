---
description: "Install APCore Kit in Python, TypeScript, or Rust, verify the commands, and start your first MCP server, A2A agent, or CLI in five minutes."
---

# Install and first run

`apcore-kit` is the package name on PyPI, npm, and crates.io. It re-exports Core and
provides optional host layers (`config`, `runtime`, `ops`, `toolkit`, `packs`, `app`)
plus the callable surfaces (`mcp`, `a2a`, `cli`). The layers and surfaces are opt-in
through extras, subpaths, and Cargo features.

New here? Read [How APCore Kit works](concepts.md) first — five terms, two minutes —
or jump straight to [Choose your surface](choose-surface.md) if you only want one adapter.

## How to read this documentation

| If you are… | Start with | Then read |
| --- | --- | --- |
| **New to APCore Kit** | This page | [How APCore Kit works](concepts.md) → [Choose your surface](choose-surface.md) → the matching surface quickstart |
| **A developer integrating or migrating** | [Packages and imports](reference/packages.md) | [Core 0.35 & Kit 0.3 Migration Guide](migration/core-0.35-kit-0.3.md) → [Layered architecture spec](spec/0.3-layer-architecture.md) → `docs/spec/` |
| **An AI coding agent** | [Agent Skill](skills.md) · [llms.txt](https://apcore-kit.apstack.org/llms.txt) | This page, [Packages and imports](reference/packages.md), and the surface specs; treat pages marked **Historical 0.2.x reference** as legacy only |

## Before you start

1. **A language runtime** — Python 3.11+, Node.js 20.10+, or Rust 1.88+.
2. **Core** — the runtime that defines, registers, and executes modules, and applies
   validation, authorization, and approval. The Kit brings a compatible Core with it; you
   only declare Core yourself if your code imports it directly.
3. **Something to expose** — an APCore project with an extensions directory, or an
   OpenAPI 3.0/3.1 document if you want the MCP or A2A OpenAPI backend.

For a Core-only project — defining and running capabilities in code with no protocol —
install Core alone:

=== "Python"

    ```bash
    python -m pip install apcore
    ```

=== "TypeScript"

    ```bash
    npm install apcore-js
    ```

=== "Rust"

    ```bash
    cargo add apcore
    ```

The [Core quickstart](https://apcore.apstack.org/getting-started/) builds a governed
module in five minutes if you do not have one yet.

## Install APCore Kit

These examples target Kit 0.4.2 and Core 0.35.x. For upgrades, see the
[Health response migration](reference/packages.md#health-response-migration) and
[CLI input precedence](cli/reference.md#module-execution-options). Install one
compatible copy of Core. TypeScript declares Core as a required peer.

If your modules use [exact numeric strings](concepts.md#exact-numeric-values),
select Core 0.35.1 within the supported 0.35.x range. Check the installed or
linked Core version when upgrading an existing lockfile. Kit 0.4.2 alone
does not add `x-apcore-exact` validation to Core 0.35.0.

=== "Python"

    The base install re-exports Core. Add an extra for each adapter you use.

    ```bash
    python -m pip install 'apcore-kit[mcp,a2a,cli]'
    ```

    Replace `python -m pip` with `uv add` or `poetry add` if that is how your project
    manages dependencies. Use `apcore-kit[app]` for host assembly or opt into
    `[config]`, `[runtime]`, `[ops]`, and `[toolkit]` individually.

=== "TypeScript"

    Install Core and Kit together, then add the optional peers for the surfaces
    you use. `js-yaml` enables YAML configuration.

    ```bash
    npm install apcore-js apcore-kit
    ```

    Import Core from `apcore-kit/core`, the Toolkit from `apcore-kit/toolkit`, and
    browser code from `apcore-kit/toolkit/browser`. See the [package reference](reference/packages.md)
    for the peer dependencies of each surface.

=== "Rust"

    The base crate re-exports Core. Cargo features enable the Toolkit,
    adapters, their binaries, and Core capabilities.

    ```bash
    cargo add apcore-kit --features mcp,a2a,cli
    cargo add apcore-kit --features core-macros,toolkit
    ```

    `apcore_kit::core` is the re-exported Core. The `#[module]` macro needs
    `crate = ::apcore_kit::core` unless the crate also depends on `apcore` directly.

## Confirm the install

=== "Python"

    ```bash
    mkdir -p extensions
    apcore-mcp --help
    apcore-a2a --help
    apcore-cli --help
    ```

    The three commands come from the package scripts. If a command is missing, the
    matching extra is not installed.

=== "TypeScript"

    ```bash
    mkdir -p extensions
    npm exec -- apcore-mcp --help
    npm exec -- apcore-a2a --help
    npm exec -- apcore-cli --help
    ```

=== "Rust"

    Binaries are installed separately from the library dependency.

    ```bash
    cargo install apcore-kit --locked --features mcp-host,a2a-host,cli-host,openapi --bins
    apcore-mcp --help
    apcore-a2a --help
    apcore-cli --help
    ```

    The Rust `apcore-mcp` binary serves OpenAPI backends (`--from-openapi`) and rejects
    `--extensions-dir`; native Rust modules are served by building `APCoreMCP` in code.

## Your first run

### Option A: drive existing modules from a terminal

Fastest path — no code to write. If you do not have modules yet, point at the examples
that ship with the repository:

```bash
clone_dir=$(mktemp -d)
git clone --depth 1 https://github.com/apstack/apcore-kit.git "$clone_dir"
export APCORE_EXTENSIONS_ROOT="$clone_dir/python/examples/cli/extensions"

apcore-cli apcli list
apcore-cli apcli describe math.add
apcore-cli math add --a 5 --b 10
# {"sum": 15}
```

With your own modules, set `APCORE_EXTENSIONS_ROOT` (or pass `--extensions-dir`) and run
the same commands. Continue with the [CLI quickstart](cli/getting-started.md).

### Option B: serve modules to an AI client over MCP

```bash
# stdio, for Claude Desktop and similar clients
apcore-mcp --extensions-dir ./extensions
```

Rust differs: the standalone `apcore-mcp` binary serves OpenAPI backends only
(`apcore-mcp --from-openapi ./openapi.yaml`) and rejects `--extensions-dir`; serve native
Rust modules by building `APCoreMCP` in code. See [Packages and imports](reference/packages.md#command-line-entry-points).

Then add the server to the client's configuration (absolute path):

```json
{
  "mcpServers": {
    "apcore": {
      "command": "apcore-mcp",
      "args": ["--extensions-dir", "/absolute/path/to/extensions"]
    }
  }
}
```

Continue with the [MCP quickstart](mcp/getting-started.md).

### Option C: serve modules to other agents over A2A

```bash
apcore-a2a serve --extensions-dir ./extensions --name "My Agent" --port 8000
curl -s http://localhost:8000/.well-known/agent-card.json | jq .name
```

`serve` is the Python and TypeScript spelling. The Rust binary has no `serve` subcommand:
pass the same flags directly (`apcore-a2a --extensions-dir ./extensions --name "My
Agent" --port 8000`).

Continue with the [A2A quickstart](a2a/getting-started.md).

### Option D: build your own adapter or metadata pipeline

```python
from apcore_kit.toolkit import BaseScanner, ScannedModule
```

Continue with the [Toolkit quickstart](toolkit/getting-started.md).

## Import paths at a glance

| API | Python | TypeScript | Rust |
| --- | --- | --- | --- |
| Core | `apcore` | `apcore-js` | `apcore` |
| Toolkit | `apcore_kit.toolkit` | `apcore-kit/toolkit` | `apcore_kit::toolkit` |
| MCP | `apcore_kit.mcp` | `apcore-kit/mcp` | `apcore_kit::mcp` |
| A2A | `apcore_kit.a2a` | `apcore-kit/a2a` | `apcore_kit::a2a` |
| CLI | `apcore_kit.cli` | `apcore-kit/cli` | `apcore_kit::cli` |

The TypeScript package root re-exports the Toolkit. Full extras, features, and subpath
details are in [Packages and imports](reference/packages.md).

!!! note "Using an AI coding agent?"
    Point it at the published [llms.txt](https://apcore-kit.apstack.org/llms.txt) and the
    [Core 0.35 & Kit 0.3 Migration Guide](migration/core-0.35-kit-0.3.md). The older
    PRD/SRS/technical-design/test-plan documents and pre-0.3 feature pages are marked
    **Historical 0.2.x reference**; current APIs are defined by `docs/spec/`,
    `docs/reference/packages.md`, and the surface quickstarts.

## Where to go next

<div class="grid cards" markdown>

-   :material-compass-outline:{ .lg .middle } **Not sure which adapter?**

    ---

    Match the caller you need to support to the surface that serves it.

    [:octicons-arrow-right-24: Choose your surface](choose-surface.md)

-   :material-cube-outline:{ .lg .middle } **Learn the model**

    ---

    Modules, registries, executors, display overlays, and why governance never moves.

    [:octicons-arrow-right-24: How APCore Kit works](concepts.md)

-   :material-lifebuoy:{ .lg .middle } **Something failed?**

    ---

    Install, discovery, approval, and connection problems, with the fix for each.

    [:octicons-arrow-right-24: Troubleshooting](troubleshooting.md)

</div>

## Upgrading from the separate packages

The pre-unification `apcore-toolkit`, `apcore-mcp`, `apcore-a2a`, and `apcore-cli`
distributions are replaced by `apcore-kit`. The command names stay the same. The
[migration guide](migration/unified-sdk.md) maps old dependencies, imports, Python extras,
and Rust features to their replacements.
