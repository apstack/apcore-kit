"""Launch MCP server with all example modules — class-based + binding.yaml.

Usage (from the project root):
    PYTHONPATH=./python/examples/mcp/binding_demo python python/examples/mcp/run.py

Then open http://127.0.0.1:8000/explorer/ in your browser.

Enable JWT authentication by setting APCORE_JWT_SECRET:
    APCORE_JWT_SECRET=my-secret python python/examples/mcp/run.py

Then test with curl:
    curl http://localhost:8000/health                        # 200 (exempt)
    curl http://localhost:8000/mcp                           # 401 (no token)
    curl -H "Authorization: Bearer <token>" localhost:8000/mcp  # 200
"""

import os
from pathlib import Path



from apcore_kit.mcp import JWTAuthenticator, serve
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

# 3. Build JWT authenticator if APCORE_JWT_SECRET is set
authenticator = None
jwt_secret = os.environ.get("APCORE_JWT_SECRET")
if jwt_secret:
    authenticator = JWTAuthenticator(key=jwt_secret)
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
    print("JWT authentication:  disabled (set APCORE_JWT_SECRET to enable)")

# 4. Launch MCP server with Explorer UI
serve(
    registry,
    transport="streamable-http",
    host="127.0.0.1",
    port=8000,
    explorer=True,
    allow_execute=True,
    authenticator=authenticator,
    explorer_title="APCore MCP Examples Explorer",
    explorer_project_name="apcore-mcp",
    explorer_project_url="https://github.com/apstack/apcore-mcp-python",
)
