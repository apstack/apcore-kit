---
description: "Rename apcore-surfaces to apcore-kit: what changed in each language, how to update imports, and how to keep Core shared with framework adapters."
---

# Rename: `apcore-surfaces` → `apcore-kit`

The package is now **APCore Kit** (`apcore-kit`) on PyPI, npm, and crates.io. The
components did not change: Toolkit, MCP, A2A, and CLI keep their names, options, and
relative import paths. What changed is the distribution name, the Python package
directory, and the documentation domain.

There is no automatic redirect between packages. `apcore-surfaces` `0.1.0`/`0.1.1` stay
published so existing lockfiles keep resolving; new work should move to `apcore-kit`
`0.2.0`.

## What changed

| | Before | After |
| --- | --- | --- |
| Distribution | `apcore-surfaces` | `apcore-kit` |
| Python module | `apcore_surfaces` | `apcore_kit` |
| TypeScript subpaths | `apcore-surfaces/toolkit`, `/mcp`, `/a2a`, `/cli` | `apcore-kit/toolkit`, `/mcp`, `/a2a`, `/cli` |
| Rust crate | `apcore-surfaces` | `apcore-kit` |
| Commands | `apcore-mcp`, `apcore-a2a`, `apcore-cli` | unchanged |
| Docs | `surfaces.apstack.org` | `kit.apstack.org` |
| Extras and features | `mcp`, `a2a`, `cli`, … | unchanged, plus `core-*` |
| Core dependency | exact `==0.34.1` | compatible range `>=0.34.1,<0.35` |

The TypeScript package root still re-exports the Toolkit, so `import { OpenAPIScanner }
from "apcore-kit"` keeps working exactly as it did from the old root.

## New: Core through the Kit

`apcore-kit/core` re-exports APCore, so an application that installed only the Kit can
use Core without declaring `apcore` itself:

=== "Python"

    ```python
    from apcore_kit.core import APCore, Registry
    from apcore_kit.core.registry import Registry
    ```

=== "TypeScript"

    ```typescript
    import { APCore } from "apcore-kit/core";
    import { Config } from "apcore-kit/core/config";
    ```

=== "Rust"

    ```rust
    use apcore_kit::core::{APCore, Registry};
    ```

The re-export is the same Core, not a copy: classes, exceptions, and global registries are
shared with code that imports `apcore` directly. Importing `apcore` remains supported and
is still the right choice for a package that only needs the runtime. See
[Packages and imports](../reference/packages.md#core-through-the-kit) for the limits of
each language's forwarding.

## Update a project

=== "Python"

    ```bash
    uv remove apcore-surfaces
    uv add 'apcore-kit[mcp,a2a,cli]'
    ```

    Then rewrite imports:

    ```bash
    rg -l 'apcore_surfaces' | xargs sed -i '' 's/apcore_surfaces/apcore_kit/g'
    ```

    If the project declares `apcore` itself, keep it only when your code imports Core, and
    widen the pin to `apcore>=0.34.1,<0.35`.

=== "TypeScript"

    ```bash
    npm uninstall apcore-surfaces
    npm install apcore-kit
    ```

    Update import specifiers from `apcore-surfaces/...` to `apcore-kit/...`; the subpath
    names after the package name are unchanged. Keep `apcore-js` as a direct dependency
    only when your code imports it, and use a range such as `^0.34.1`.

=== "Rust"

    ```bash
    cargo remove apcore-surfaces
    cargo add apcore-kit --features mcp,a2a,cli
    ```

    Feature names are unchanged. Rename the dependency in `Cargo.toml` and rewrite
    `apcore_surfaces::` paths to `apcore_kit::`. A crate that used `#[apcore::module]`
    keeps working if it still depends on `apcore`; without that dependency, add
    `crate = ::apcore_kit::core` to the attribute.

## Keep Core shared

The Kit accepts any `0.34.x` Core. A framework adapter that depends on `apcore` (or
`apcore-js`) must accept an overlapping range, or the resolver installs two copies and
`isinstance` checks and Core's global registry stop agreeing across the boundary.

```bash
pip check                     # Python
npm ls apcore-js              # npm: expect a single version
cargo tree -d -i apcore       # Cargo: expect no duplicate
```

Mixed usage is supported: one module can import `apcore`, another `apcore_kit.core`, and
they share the same objects.

## Roll back

The old packages were not unpublished. Pin `apcore-surfaces==0.1.1`,
`apcore-surfaces@0.1.0`, or `apcore-surfaces = "0.1.1"` to return to the previous release;
`apcore-surfaces` `0.1.x` keeps working with Core `0.34.1`. The npm package is marked
deprecated with a pointer to `apcore-kit`, so a fresh install prints a notice but still
resolves.
