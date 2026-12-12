"""Launch MCP server with binding.yaml modules — zero code intrusion demo.

Usage:
    PYTHONPATH=./python/examples/mcp/binding_demo python python/examples/mcp/binding_demo/run.py

Then open http://127.0.0.1:8000/explorer/ in your browser.
"""

from pathlib import Path

from apcore import Registry

from apcore_kit.mcp import serve
from apcore_kit.toolkit import BindingLoader

# 1. Load modules from binding.yaml files (myapp.py stays untouched)
registry = Registry()
loader = BindingLoader()
modules = loader.load_binding_dir(str(Path(__file__).resolve().parent / "extensions"), registry)
print(f"Loaded {len(modules)} module(s) from binding files")

# 2. Launch MCP server with Explorer UI
serve(
    registry,
    transport="streamable-http",
    host="127.0.0.1",
    port=8000,
    explorer=True,
    allow_execute=True,
    explorer_title="APCore MCP Explorer",
    explorer_project_name="apcore-mcp",
    explorer_project_url="https://github.com/apstack/apcore-mcp-python",
)
