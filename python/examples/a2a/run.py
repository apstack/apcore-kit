"""Launch A2A agent server with all example modules — class-based + binding.yaml.

Usage (from the project root):
    PYTHONPATH=./python/examples/a2a/binding_demo python python/examples/a2a/run.py

Then open http://127.0.0.1:8000/explorer/ in your browser.

Enable JWT authentication by setting JWT_SECRET:
    JWT_SECRET=my-secret PYTHONPATH=./python/examples/a2a/binding_demo python python/examples/a2a/run.py

Then test with curl:
    # Agent card (always accessible; 0.3 alias /.well-known/agent.json also served)
    curl http://localhost:8000/.well-known/agent-card.json

    # Send a message (JSON-RPC). `message/send` is the A2A 0.3 method name, so the
    # payload must be in 0.3 shape too: `role: "user"` and a `kind`-tagged part.
    # The 1.0 shape (`ROLE_USER`, a flat `{"text": ...}` part) is rejected with
    # -32600 on this method — 1.0 names it `SendMessage` and needs A2A-Version: 1.0.
    # Add "metadata":{"skillId":"<module id>"} to route to a module; without it the
    # server answers with a FAILED task. The Explorer lists the available ids.
    curl -X POST http://localhost:8000/ \\
      -H "Content-Type: application/json" \\
      -d '{"jsonrpc":"2.0","id":1,"method":"message/send","params":{"message":{
        "role":"user","messageId":"msg-1","parts":[{"kind":"text","text":"Hello!"}]}}}'
"""

import os
from pathlib import Path

from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer

from apcore_kit.a2a import serve
from apcore_kit.a2a.auth import JWTAuthenticator
from apcore_kit.toolkit import BindingLoader, create_discovery_registry

# 1. Discover class-based modules from extensions/
examples = Path(__file__).resolve().parent
registry = create_discovery_registry([examples / "extensions"])
n_class = len(registry.list())

# 2. Load binding.yaml modules into the same registry
loader = BindingLoader()
binding_modules = loader.load_binding_dir(str(examples / "binding_demo" / "extensions"), registry)

print(f"Class-based modules: {n_class}")
print(f"Binding modules:     {len(binding_modules)}")
print(f"Total:               {len(registry.module_ids)}")

# 4. Build JWT authenticator if JWT_SECRET is set
auth = None
jwt_secret = os.environ.get("JWT_SECRET")
if jwt_secret:
    auth = JWTAuthenticator(key=jwt_secret)
    print("JWT authentication:  enabled (HS256)")
    # Generate a sample token for testing
    import jwt as pyjwt

    sample_token = pyjwt.encode(
        {"sub": "demo-user", "type": "user", "roles": ["admin"]},
        jwt_secret,
        algorithm="HS256",
    )
    print(f"Sample token:        {sample_token}")
else:
    print("JWT authentication:  disabled (set JWT_SECRET to enable)")

print()
print("Explorer UI:         http://127.0.0.1:8000/explorer/")
print("Agent Card:          http://127.0.0.1:8000/.well-known/agent-card.json")
print()

# 5. Launch A2A server with Explorer UI
serve(
    registry,
    authorizer=AllowAllAuthorizer(),
    audit_sink=InMemoryAuditSink(),
    host="127.0.0.1",
    port=8000,
    explorer=True,
    auth=auth,
)
