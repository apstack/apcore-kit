---
description: "APCore Kit core layer: the exact re-export of apcore and apcore-js, its import paths, identity guarantees, and the per-language limits."
---

# Core Re-Export (`core`)

`core` is the exact Core runtime, re-exported through `apcore-kit`. It is not a
fork or wrapper: classes, functions, exceptions, traits, and process-wide state are
the same objects as in `apcore` / `apcore-js`.

| Language | Import path |
| --- | --- |
| Python | `apcore_kit.core` (full public tree mirrored, including `apcore_kit.core.registry`) |
| TypeScript | `apcore-kit/core`, `apcore-kit/core/perception`, `apcore-kit/core/context-keys` |
| Rust | `apcore_kit::core` (a `pub use apcore as core` re-export) |

## Why it exists

One dependency (`apcore-kit`) is enough to reach both Core and the Kit layers. The
re-export also guarantees single-copy identity: an object registered or governed
through `apcore` and one reached through `apcore_kit.core` are the same objects.

=== "Python"

    ```python
    from apcore_kit.core import APCore, Registry
    from apcore_kit.core.registry import Registry as RegistryFromSubmodule
    ```

=== "TypeScript"

    ```typescript
    import { APCore } from "apcore-kit/core";
    import { Config } from "apcore-kit/config";
    ```

=== "Rust"

    ```rust
    use apcore_kit::core::{APCore, Registry};
    ```

## Per-language limits

- **Python mirrors Core's public module tree.** Deep imports such as
  `apcore_kit.core.registry.registry` forward to the original Core objects. Private
  paths such as `apcore._sync_bridge` are not mirrored.
- **TypeScript exposes portable mirrors only.** `apcore-kit/core`,
  `apcore-kit/core/perception`, and `apcore-kit/core/context-keys` re-export
  `apcore-js`. The Node-only passthrough subpaths (`./core/full`, `./core/config`,
  `./core/discovery`, `./core/sys-modules`, `./core/events`, `./core/compiler`,
  `./core/observability`) are retired; import their replacements from
  `apcore-kit/config`, `apcore-kit/runtime`, `apcore-kit/ops`, and
  `apcore-kit/toolkit`.
- **Rust re-exports the crate.** `apcore_kit::core::…` is literally `apcore::…`.
  `core-macros` is the one remaining Core feature forwarder; enable it when using
  the `#[module]` macro through the Kit alias.

!!! warning "Rust's `#[module]` macro defaults to `::apcore`"
    In a crate that does not depend directly on `apcore`, pass the Core path
    explicitly (or add `apcore` as a dependency):

    ```rust
    #[apcore_kit::core::module(
        id = "app.echo",
        description = "Echo a string",
        crate = ::apcore_kit::core
    )]
    async fn echo(input: String) -> Result<String, apcore_kit::core::ModuleError> {
        Ok(input)
    }
    ```

## Boundary

`core` depends only on the Core crate/package and imports no other Kit layer. Core
remains pure-memory and zero-I/O; host layers (`config`, `runtime`, `ops`,
`toolkit`, `packs`, `app`) live in `apcore-kit`.

## Related pages

- [Host Layers overview](index.md)
- [Packages and imports](../reference/packages.md)
- [0.3 Layered Architecture Specification](../spec/0.3-layer-architecture.md)
- [APCore Core documentation](https://apcore.apstack.org/)
