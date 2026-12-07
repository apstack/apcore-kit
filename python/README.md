# APCore Kit for Python

Install Core, the Toolkit, and the adapters with `pip install 'apcore-kit[mcp,a2a,cli]'`. Core is reachable as `apcore_kit.core` (for example `from apcore_kit.core import APCore`); add the `core-config`, `core-discovery`, `core-events`, or `core-observability` extra to enable the matching Core capability.

Run development commands from `python/`.

```sh
uv sync --locked --all-extras
uv run --no-sync python -m pytest
uv build
```

[APCore Kit documentation](https://apcore-kit.apstack.org/)
