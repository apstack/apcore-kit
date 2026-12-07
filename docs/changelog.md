# Changelog

## SDK changelogs

- [Python](https://github.com/apstack/apcore-kit/blob/main/python/CHANGELOG.md)
- [Rust](https://github.com/apstack/apcore-kit/blob/main/rust/CHANGELOG.md)
- [TypeScript](https://github.com/apstack/apcore-kit/blob/main/typescript/CHANGELOG.md)

## 0.2.1

- Fix Windows address reuse in the Python Prometheus listener and reduce Rust CLI stack usage.
- Add Windows CI coverage for all three SDKs, including package verification.
- Expand SDK READMEs, refresh the documentation homepage, and fix the [A2A quickstart](a2a/getting-started.md) for Python, Rust, and TypeScript, including streaming examples.

## 0.2.0

- Rename the package from `apcore-surfaces` to `apcore-kit` in all three registries; the Python module becomes `apcore_kit`.
- Re-export Core as `core` in every language, so a single dependency reaches both the runtime and the adapters.
- Accept Core `>=0.34.1,<0.35` instead of an exact pin, so framework adapters and the Kit can share one Core.
- Keep the Toolkit, MCP, A2A, and CLI component names, extras, features, and command names unchanged.

The [migration guide](migration/unified-sdk.md) maps earlier package names and installation commands. The [original repositories](https://github.com/apstack/apcore-kit/blob/main/migration/sources.tsv) contain earlier changes.
