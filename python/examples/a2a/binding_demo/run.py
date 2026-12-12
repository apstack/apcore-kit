"""Launch A2A agent server with binding.yaml modules — zero code intrusion demo.

Usage:
    PYTHONPATH=./python/examples/a2a/binding_demo python python/examples/a2a/binding_demo/run.py

Then open http://127.0.0.1:8000/explorer/ in your browser.
"""

from pathlib import Path

from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore import Registry

from apcore_kit.a2a import serve
from apcore_kit.toolkit import BindingLoader

# 1. Load modules from binding.yaml files (myapp.py stays untouched)
registry = Registry()
loader = BindingLoader()
modules = loader.load_binding_dir(str(Path(__file__).resolve().parent / "extensions"), registry)
print(f"Loaded {len(modules)} module(s) from binding files")

print()
print("Explorer UI:  http://127.0.0.1:8000/explorer/")
print("Agent Card:   http://127.0.0.1:8000/.well-known/agent-card.json")
print()

# 3. Launch A2A server with Explorer UI
serve(
    registry,
    authorizer=AllowAllAuthorizer(),
    audit_sink=InMemoryAuditSink(),
    host="127.0.0.1",
    port=8000,
    explorer=True,
)
