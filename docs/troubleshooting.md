---
description: "Troubleshooting and FAQ for APCore Kit: module discovery, schema validation, approval and ACL denials, MCP client connection, A2A Agent Cards, Rust features, TypeScript keytar, and documentation builds."
---

# Troubleshooting & FAQ

Start with the symptom. Each entry names the cause and the fix, in the order the
problem usually appears.

## Installation and versions

??? question "`ModuleNotFoundError: No module named 'apcore_kit.mcp'`"

    The base Python install contains only the Core re-export. Install the extra for the
    layer or adapter you use:

    ```bash
    pip install 'apcore-kit[mcp]'
    pip install 'apcore-kit[toolkit]'
    ```

    The same applies to `apcore_kit.a2a`, `apcore_kit.cli`, and the other host layers.
    See [Packages and imports](reference/packages.md#python-extras).

??? question "Rust: `unresolved import apcore_kit::mcp` (or `a2a`, `cli`)"

    Adapters are behind Cargo features. Add the feature for each module you use:

    ```toml
    apcore-kit = { version = "0.4", features = ["mcp"] }
    ```

    `features = ["all"]` enables everything. If `HTTPProxyRegistryWriter`,
    `DeviceAuthClient`, or `PrometheusServer` is missing, enable `http-proxy`,
    `device-auth`, or `prometheus-server` — the unified crate leaves them off by default.

??? question "TypeScript: cannot resolve `apcore-kit/mcp`"

    Server and CLI entry points are separate subpaths, not part of the root export:

    ```typescript
    import { serve } from "apcore-kit/mcp";   // not from "apcore-kit"
    ```

    The root export is the Toolkit. Browser and worker code should use
    `apcore-kit/toolkit/browser`, which never imports Node-only modules.

??? question "Two versions of Core are installed"

    `apcore-kit` `0.4.x` accepts Core `>=0.35.0,<0.36`. If your project also declares Core, align
    the ranges. pip rejects incompatible requirements; npm or Cargo may resolve two
    copies, causing types or runtime state to diverge.

    ```bash
    pip install 'apcore>=0.35.0,<0.36' 'apcore-kit[mcp]>=0.4,<0.5'
    npm install 'apcore-js@^0.35.0' 'apcore-kit@^0.4.1'
    cargo add 'apcore@0.35.0'
    cargo add 'apcore-kit@0.2' --features mcp
    ```

    Check the resolved graph with `pip check`, `npm ls apcore-js`, or
    `cargo tree -d -i apcore`.

??? question "The old `apcore-mcp`, `apcore-a2a`, or `apcore-cli` package is still installed"

    Install the unified package in a fresh environment. The old and new distributions
    both provide the same executable names, so a stale environment can silently run the
    old binary. See [Upgrade to the unified SDK](migration/unified-sdk.md).

## Modules and discovery

??? question "`apcore-cli: module not found` — exit code `44`"

    Exit `44` covers not-found, disabled, load errors, and dependency problems. Check,
    in order:

    1. Is the extensions directory the one you think? `--extensions-dir` beats
       `APCORE_EXTENSIONS_ROOT`, which beats `apcore.yaml`, which beats `./extensions`.
    2. Does the module appear at all? `apcore-cli apcli list`.
    3. Is it filtered out of the command tree? See
       [Exposure Filtering](cli/reference.md); hidden modules remain
       callable through `apcore-cli apcli exec <module_id>`.
    4. Is it disabled at runtime? Check the host registry or Toggle state. Health reports recorded calls and errors independently of enablement.

??? question "The module runs from code but no surface finds it"

    The adapters read the **registry**, not your imports. Register the module, or point the
    adapter at the directory that discovery scans:

    ```python
    from apcore_kit.toolkit import create_discovery_registry

    registry = create_discovery_registry(["./extensions"])
    ```

    A plain file inside the extensions directory is discovered only if it declares a
    binding (decorator, class attributes, or a `.binding.yaml` next to it).

??? question "Every tool or skill is missing from the listing"

    If an ACL is attached with `default_effect: deny` and no matching rule, callers are
    denied — and A2A also removes those skills from the public Agent Card. Add an
    explicit allow rule for the module IDs you intend to expose. See
    [ACL Builder](spec/acl-rule-engine.md).

## Schema validation and input

??? question "Exit code `45` — schema validation error"

    The input did not satisfy `input_schema`. Use `--dry-run` to see which field failed
    without executing:

    ```bash
    apcore-cli math add --a 5 --b hello --dry-run
    ```

    `apcli validate <module_id> --input '<json>'` runs the same preflight checks.

??? question "`--input -` reads nothing when the command runs in CI"

    `--input -` requires stdin. If the process has no stdin (some CI runners), pass flags
    instead, or supply the JSON through a file with a shell redirect. Inputs above the
    size limit need `--large-input`.

??? question "Boolean and enum flags do not exist"

    Flags come from the schema. A boolean property becomes `--flag` / `--no-flag`; an
    `"enum": [...]` property becomes a validated choice. If the flag is absent, the
    property is not in `input_schema` or is not a supported type — check
    `apcore-cli apcli describe <module_id>`.

## Approval and ACL

??? question "Exit code `46` — approval denied or timed out"

    Modules annotated `requires_approval`, or matched by an ACL rule with
    `approval: required`, need a human decision. In an interactive terminal you get a
    prompt (default timeout 60s). In automation:

    ```bash
    apcore-cli db.dangerous --yes
    # or, for a whole session
    export APCORE_CLI_AUTO_APPROVE=1
    ```

    A non-TTY session with no bypass **fails closed** — that is the intended behaviour,
    not a bug.

??? question "Exit code `77` — ACL or policy denied"

    Identity or rules denied the call. Exit `75` is a retryable policy evaluation
    failure. Check the caller identity your adapter supplies (JWT claims for MCP/A2A),
    then the rules for that `caller_id` and module ID.

??? question "Approval prompts never appear for an MCP client"

    Approval needs an elicitation-capable client. If the client cannot elicit, the
    bridge cannot ask, and the call fails closed. Use
    [Approval Handler (Phase B)](mcp/configuration.md) for out-of-band
    decisions.

## MCP

??? question "The client starts the server but lists zero tools"

    - Confirm the client config uses an **absolute** path for the extensions directory.
    - Run the command by hand first: `apcore-mcp --extensions-dir /abs/path`.
    - stdio servers write protocol frames to stdout. Anything else your modules print to
      stdout corrupts the stream — use stderr for logging.

??? question "`--extensions-dir` is rejected by the Rust `apcore-mcp`"

    The standalone Rust binary serves OpenAPI backends only:

    ```bash
    apcore-mcp --from-openapi ./openapi.yaml
    ```

    To serve native Rust modules, build the server in code
    (`APCoreMCP::builder().backend(executor).build()?.serve()?`). See
    [MCP quickstart](mcp/getting-started.md).

??? question "The Explorer loads, but the Execute button does nothing"

    Explorer execution is opt-in. Start the server with `--allow-execute` (CLI) or the
    equivalent option in code, and only on a trusted network — the Explorer is a
    development tool.

## A2A

??? question "`/.well-known/agent-card.json` returns 404"

    The card is served by the A2A server, not by whatever proxy sits in front of it.
    Check that the request reaches the server (raw `curl` against the bind port), then
    that the reverse proxy forwards `/.well-known/` unchanged. Keep the public `url`
    option aligned with the externally visible base URL so the card advertises reachable
    endpoints.

??? question "Skills are missing from the Agent Card but invocable by ID"

    The public card subtracts skills an anonymous caller may not invoke and skills that
    require approval. Those skills still exist; they are simply not advertised. See
    [Adapters](a2a/index.md).

??? question "Streaming stops early"

    A stream ends on a terminal task state. If you expected more updates, check the task
    state in the last event and whether the module emits progress at all. Cancellation is
    cooperative — a module that ignores the cancel token keeps running until it returns.

??? question "The Explorer asks for the token again after a reload"

    Bearer tokens are kept in memory, never in storage. Re-enter the token after a
    reload. Copied `curl` commands contain the placeholder `YOUR_TOKEN`, not the real
    credential.

## CLI extras

??? question "Device login fails in TypeScript with a keytar error"

    `keytar` is an optional peer dependency. Either install a system keyring and
    `keytar`, or switch to file storage:

    ```yaml
    auth:
      device:
        token_storage: file
    ```

??? question "`--sandbox` is accepted but does nothing"

    `--sandbox` is reserved and currently hidden; it does not isolate execution yet. Do
    not rely on it as a security boundary. Use process-level isolation in your runner
    instead.

??? question "Output differs between the Python and Rust CLIs"

    `csv` and `jsonl` are byte-equivalent across SDKs and guarded by conformance
    fixtures; `table` and terminal-width wrapping are presentation-local and may differ.
    For pipeline-stable output, pin `--format json`, `csv`, or `jsonl`. See
    [Output Formatter](layers/toolkit-formatting.md).

## Documentation and contribution

??? question "`mkdocs build --strict` fails locally"

    Install Material for MkDocs, then build through the repository script so link and
    version checks run:

    ```bash
    python -m pip install mkdocs-material
    ./scripts/build-site.sh _site
    ```

    The script also validates that the landing page links resolve and generates each
    surface's `llms-full.txt`.

??? question "Where do conformance fixtures live, and how do I run one suite?"

    Fixtures are in `conformance/<surface>/fixtures/`. Run the SDK suite you changed and
    the shared fixture tests:

    ```bash
    uv run --project python --no-sync python -m pytest python/tests
    pnpm --dir typescript test
    cargo test --manifest-path rust/Cargo.toml --locked --all-features
    ```

    See [Cross-SDK Conformance](toolkit/reference/conformance.md) for ownership rules.

## Still stuck?

- [Choose your surface](choose-surface.md) — confirm you are using the right component.
- [Glossary](glossary.md) — decode a term in an error message.
- [GitHub issues](https://github.com/apstack/apcore-kit/issues) — search before
  filing; include the SDK version, Core version, and the exact command.
