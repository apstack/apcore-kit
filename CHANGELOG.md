# Changelog

## SDK changelogs

- [Python](python/CHANGELOG.md)
- [Rust](rust/CHANGELOG.md)
- [TypeScript](typescript/CHANGELOG.md)

## [0.2.1] - 2026-12-07

- Fix Windows address reuse in the Python Prometheus listener so a second listener on the same address and port fails at bind time.
- Reduce Rust CLI stack usage by allocating sandbox output buffers on the heap.
- Add Windows CI coverage for all three SDKs, including package verification.
- Expand SDK READMEs, refresh the documentation homepage and links, and fix the A2A quickstart for Python, Rust, and TypeScript, including streaming examples.

## [0.2.0] - 2026-12-07

- Rename the package from `apcore-surfaces` to `apcore-kit` in all three registries; the Python module becomes `apcore_kit`.
- Re-export Core as `core` in every language, so a single dependency reaches both the runtime and the adapters.
- Accept Core `>=0.34.1,<0.35` instead of an exact pin, so framework adapters and the Kit can share one Core.
- Keep the Toolkit, MCP, A2A, and CLI component names, extras, features, and command names unchanged.

## Documentation

- Reorganise the documentation portal around a single entry path: install and first run,
  how the surfaces work, how to choose one, and a glossary.
- Add a cross-surface reference for packages and imports, plus a troubleshooting and FAQ
  page.
- Give every surface an overview page for orientation and a separate reference page where
  one is needed (CLI command reference).
- Point links at the unified repository, the APStack organisation, and the current
  documentation site.

## Repository changes

- Consolidate the Toolkit, MCP, A2A, and CLI repositories, with shared conformance fixtures and one source for A2A Explorer.
- Gate every SDK source tree with `apdev-rs check-chars` in the `Source characters` workflow, and keep the one test fixture that holds CJK text in escape form.
- Verify each language release against its selected downstream consumers and record its archive digests and registry results.

The [migration guide](docs/migration/unified-sdk.md) maps earlier package names and installation commands. The [original repositories](migration/sources.tsv) contain earlier changes.
