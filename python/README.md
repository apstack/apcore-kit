# APCore Kit for Python

APCore Kit bundles the [APCore runtime](https://apcore.apstack.org/), Toolkit,
and MCP, A2A, and CLI adapters. It requires **Python 3.11 or later**.

## Install

Kit 0.4.1 supports Core `>=0.35.0,<0.36`. See the [changelog](https://github.com/apstack/apcore-kit/blob/main/python/CHANGELOG.md) for upgrade notes.

```sh
python -m pip install apcore-kit
```

The base package re-exports Core. Add `[toolkit]` for authoring tools. Add only the adapters you need, or install
all three with the following command. If you do not already have an
`extensions/` directory, create an empty one to try the CLI:

```sh
python -m pip install "apcore-kit[mcp,a2a,cli]"
mkdir extensions
apcore-cli --help
```

## Run your first module

Save this as `echo.py`. The base install is enough to register and call a module
through Core; you do not need to add `apcore` separately.

```python
from apcore_kit.core import APCore

kit = APCore()


@kit.module(id="demo.echo", description="Echo a message")
def echo(message: str) -> dict[str, str]:
    return {"message": message}


result = kit.call("demo.echo", {"message": "Hello from APCore Kit"})
print(result["message"])
```

Run `python echo.py`. It prints `Hello from APCore Kit`.

## Choose an adapter

| Component | Import | Extra / command |
| --- | --- | --- |
| Core | `apcore_kit.core` | Base install |
| Toolkit | `apcore_kit.toolkit` | Base install |
| MCP | `apcore_kit.mcp` | `mcp` / `apcore-mcp` |
| A2A | `apcore_kit.a2a` | `a2a` / `apcore-a2a` |
| CLI | `apcore_kit.cli` | `cli` / `apcore-cli` |

Extras such as `core-config`, `core-discovery`, `core-events`, and
`core-observability` enable the matching Core capabilities. See the full list
in [Packages and imports](https://apcore-kit.apstack.org/reference/packages/#python-extras).

## Develop from a checkout

Run from `python/` with [uv](https://docs.astral.sh/uv/):

```sh
uv sync --locked --all-extras
uv run --no-sync python -m pytest
uv build
```

[Getting started](https://apcore-kit.apstack.org/getting-started/)
| [Examples](https://github.com/apstack/apcore-kit/tree/main/python/examples)
| [Changelog](https://github.com/apstack/apcore-kit/blob/main/python/CHANGELOG.md)
