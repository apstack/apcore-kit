# System Management Extension reference

This stand-alone stdio example validates part of
[#113](https://github.com/apstack/apcore-kit/issues/113) using the official MCP Python SDK
2.3.0 and the paired Core 0.35 and Kit 0.3 SDKs. See the
[extension contract](../../../docs/mcp/features/system-management-extension.md).

## Run the checks

From this directory, use Python 3.12 and the Core candidate wheel paired with this Kit checkout.

```sh
uv venv --python 3.12 .venv
uv pip install --python .venv/bin/python -r requirements-test.txt -e '../../..[mcp]' /path/to/apcore-0.35.0rc0-py3-none-any.whl
.venv/bin/python -m pytest -q
```

The same tests run through `server/discover` on MCP 2026-07-28 and `initialize` on MCP
2025-11-25. They check the shared projection fixture, ordinary discovery with extension
advertisement off, resource ACL, and control ACL and approval. For a second check with the actual
1.x client, use a separate environment.

```sh
uv venv --python 3.12 .venv-legacy
uv pip install --python .venv-legacy/bin/python 'mcp==1.30.0'
.venv-legacy/bin/python legacy_smoke.py "$PWD/.venv/bin/python"
```

## Try the stdio server

Configure a local MCP host to launch this command.

```sh
.venv/bin/python server.py --advertise-management
```

- `--advertise-management` enables discovery of `org.apstack/management` when groups are
  registered. Plain MCP lists and calls are available independently of this flag.
- `--enable-control` registers the control tools. The host selects the demo role with `--role`.
  `reader` is the default, `operator` can attempt the toggle tool, and `denied` demonstrates ACL denial.
- `--demo-approval` selects a deterministic Core handler for the demo. `missing` is the default and
  fails closed, `deny` explicitly rejects, and `allow` simulates an approval. Control state and audit
  data live in the local process.

The SDK serves `server/discover` and owns the legacy handshake. SDK 2.3.0 removes
`capabilities.extensions` during legacy serialization, so the example uses SDK middleware to
preserve the Phase A entry on the legacy response. Both resource and tool invocations use the same
Core Executor and the identity selected at server startup.

The example lives in the Kit repository. Phase C requires a reference in an official MCP SDK codebase.
