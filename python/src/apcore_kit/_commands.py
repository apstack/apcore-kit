"""Console-script entry points that can start without protocol dependencies."""

from __future__ import annotations

import sys
from importlib import import_module
from importlib.util import find_spec

from apcore_kit import __version__


def _run(component: str, summary: str, dependencies: tuple[str, ...]) -> int:
    name = f"apcore-{component}"
    arguments = sys.argv[1:]
    if arguments == ["--version"]:
        print(f"{name} {__version__}")
        return 0

    if any(find_spec(dependency) is None for dependency in dependencies):
        install = f"pip install 'apcore-kit[{component}]'"
        if arguments in (["--help"], ["-h"]):
            print(f"usage: {name} [options]\n\n{summary}\n\nRun {install} for all command options.")
            return 0
        print(f"{name} requires the {component} extra. Run {install} and try again.", file=sys.stderr)
        return 2

    import_module(f"apcore_kit.{component}.__main__").main()
    return 0


def mcp() -> int:
    """Launch the MCP adapter."""
    return _run(
        "mcp",
        "Launch an MCP server that exposes APCore modules as tools.",
        ("mcp", "mcp_embedded_ui", "jwt", "jsonschema", "referencing", "starlette", "uvicorn"),
    )


def a2a() -> int:
    """Launch the A2A adapter."""
    return _run(
        "a2a",
        "Launch an A2A server that exposes APCore modules as agent skills.",
        ("a2a", "httpx", "jwt", "starlette", "uvicorn"),
    )


def cli() -> int:
    """Launch the CLI adapter."""
    return _run(
        "cli",
        "Execute APCore modules from the command line.",
        ("click", "cryptography", "httpx", "jsonschema", "keyring", "rich"),
    )
