# APCore Kit

APCore Core, the Toolkit, and the MCP, A2A, and CLI integrations for the [APCore runtime](https://apcore.apstack.org/) ship together as `apcore-kit`. One package per language — Python, Rust, and TypeScript — with a shared conformance corpus and independent releases.

The Kit re-exports Core, so one install is enough for an application. Core stays a separate package for code that only needs the runtime; the two share types and process-wide state.

**Define a capability once in APCore; expose it to AI clients (MCP), other agents (A2A), and terminals (CLI) with identical governance.**

[Install and first run](docs/getting-started.md) · [Documentation](https://apcore-kit.apstack.org/) · [Choose your surface](docs/choose-surface.md) · [Rename guide](docs/migration/rename-to-apcore-kit.md) · [Changelog](CHANGELOG.md)

## What's in here

| Surface | What it does | Documentation | Shared conformance |
| --- | --- | --- | --- |
| Core (`core`) | Re-exports `apcore` / `apcore-js` so one dependency reaches the runtime | [Packages and imports](docs/reference/packages.md#core-through-the-kit) | [Core conformance](https://github.com/apstack/apcore/tree/main/conformance) |
| Toolkit | Scans capabilities into `ScannedModule` values, then writes, registers, or formats them | [Toolkit](https://apcore-kit.apstack.org/toolkit/) | [Fixtures](conformance/toolkit/) |
| MCP | Serves modules as Model Context Protocol tools and OpenAI functions | [MCP](https://apcore-kit.apstack.org/mcp/) | [Fixtures](conformance/mcp/) |
| A2A | Serves modules as an A2A 1.0 agent with skills, tasks, and streaming | [A2A](https://apcore-kit.apstack.org/a2a/) | [Fixtures](conformance/a2a/) |
| CLI | Projects modules into typed commands with approval gates and exit codes | [CLI](https://apcore-kit.apstack.org/cli/) | [Fixtures](conformance/cli/) |

New to the project? Read [how APCore Kit works](docs/concepts.md) for the mental model, or [install and run](docs/getting-started.md) in five minutes.

## Quick start

```bash
# Python
pip install 'apcore-kit[mcp,a2a,cli]'
apcore-cli --help

# TypeScript
npm install apcore-kit
npm exec -- apcore-cli --help

# Rust
cargo install apcore-kit --locked --features mcp,a2a,cli --bins
apcore-cli --help
```

All three packages accept Core `>=0.34.1,<0.35` and are versioned independently. Import Core from `apcore_kit.core`, `apcore-kit/core`, or `apcore_kit::core`; see [packages and imports](docs/reference/packages.md) for extras, Cargo features, subpath exports, and the limits of each forwarding layer.

## Repository layout

| Path | Contents |
| --- | --- |
| `python/` | Python SDK: `pyproject.toml`, `src/apcore_kit/{core,toolkit,mcp,a2a,cli}`, tests, examples |
| `typescript/` | TypeScript SDK: `package.json`, `src/{core,toolkit,mcp,a2a,cli}`, tests, examples |
| `rust/` | Rust SDK: `Cargo.toml`, `src/{toolkit,mcp,a2a,cli}`, binaries, tests, examples (Core is a re-export) |
| `conformance/` | Shared fixtures per surface, run by all three test suites |
| `docs/` | Documentation source (MkDocs Material) |
| `scripts/` | Release, staging, site-build, and verification tooling |
| `migration/` | Original repositories and version history for the individual packages |

## Develop from one checkout

Each SDK directory holds its package manifest, lockfile, and changelog; the package manifest defines that SDK's version. The commands below run from the repository root.

| Language | Install and test | Build a distribution |
| --- | --- | --- |
| Python | `uv sync --project python --locked --all-extras` then `uv run --project python --no-sync python -m pytest python/tests` | `uv build --project python --out-dir dist` |
| Rust | `cargo test --manifest-path rust/Cargo.toml --locked --all-features` | [Stage and package the crate](docs/migration/releasing.md#package-the-rust-sdk) |
| TypeScript | `pnpm --dir typescript install --frozen-lockfile`, `pnpm --dir typescript build`, `pnpm --dir typescript test` | `pnpm --dir typescript pack` |

Run `scripts/build-site.sh _site` with MkDocs Material installed to build the documentation; the script validates the landing page links, pins the displayed SDK versions, and generates each surface's `llms-full.txt`. The Core candidate workflow runs compatibility checks against a completed package verification run in the Core repository.

The [release workflow](docs/migration/releasing.md) accepts one or more SDK tags. [Original repositories and versions](migration/sources.tsv) provide the history for the individual packages.

## License

Apache-2.0. See [LICENSE](LICENSE).
