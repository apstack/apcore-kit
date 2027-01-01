#!/usr/bin/env python3
"""Static architectural DAG, retired-subsystem, and hygiene checker for APCore Kit 0.3 host layers.

Enforces `docs/spec/0.3-layer-architecture.md` §3.2-§3.3 across Python, TypeScript, and Rust:
  - `config`  -> `core` ONLY (forbidden: runtime, ops, toolkit, packs, app, mcp, a2a, cli)
  - `runtime` -> `core` ONLY (forbidden: config, ops, toolkit, packs, app, mcp, a2a, cli)
  - `ops`     -> `core` (+ optional config, runtime) (forbidden: toolkit, packs, app, mcp, a2a, cli)
  - Python relative imports (`from ..<layer> import ...`) are resolved and checked against the DAG
  - Rust grouped `use crate::{...}` statements and `Cargo.toml` `[features]` edges are checked
  - Zero private `apcore` imports (`from apcore... import _...`) in Python host layers
  - Zero retired 0.34.x subsystems (disk overrides, OS file watchers, retired event subscribers,
    self-rolled tracing/SpanProcessor/StorageBackend, ContextNamespace)
  - Zero downstream product names anywhere in schemas, fixtures, scripts, or host-layer code
    (verified via SHA-256 token digests so no downstream name appears in plaintext here).
"""

from __future__ import annotations

import ast
import hashlib
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_LAYERS: dict[str, set[str]] = {
    "config": {"runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"},
    "runtime": {"config", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"},
    "ops": {"toolkit", "packs", "app", "mcp", "a2a", "cli", "prometheus-server"},
    "toolkit": {"runtime", "ops", "packs", "app", "mcp", "a2a", "cli"},
    "packs": {"config", "runtime", "ops", "app", "mcp", "a2a", "cli"},
    "app": {"packs", "mcp", "a2a", "cli"},
    "mcp": {"a2a", "cli", "packs", "app"},
    "a2a": {"mcp", "cli", "packs", "app"},
    "cli": {"mcp", "a2a", "packs", "app"},
}

# Modules the 0.35 migration ledger moves out of Core. Kit must not import them.
MIGRATED_APCORE_MODULES: frozenset[str] = frozenset(
    {
        "acl",
        "acl_handlers",
        "acl_loader",
        "async_task",
        "bindings",
        "compiler",
        "config",
        "discovery",
        "events",
        "extensions",
        "full",
        "observability",
        "pipeline_config",
        "sys_modules",
    }
)

RETIRED_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("FileOverridesStore", re.compile(r"\bFileOverridesStore\b")),
    ("overrides_path", re.compile(r"\boverrides_path\b")),
    ("WebhookSubscriber", re.compile(r"\bWebhookSubscriber\b")),
    ("FileSubscriber", re.compile(r"\bFileSubscriber\b")),
    ("StdoutSubscriber", re.compile(r"\bStdoutSubscriber\b")),
    ("FilterSubscriber", re.compile(r"\bFilterSubscriber\b")),
    ("BatchSpanProcessor", re.compile(r"\bBatchSpanProcessor\b")),
    ("StorageBackend", re.compile(r"\bStorageBackend\b")),
    ("ContextNamespace", re.compile(r"\bContextNamespace\b")),
    ("filesystem_watch", re.compile(r"\bfilesystem_watch\b")),
    ("fs.watch", re.compile(r"\bfs\.watch\b")),
    ("notify_types", re.compile(r"\bnotify_types\b")),
)

# 16-hex-char SHA-256 prefixes of lowercase downstream product identifiers.
FORBIDDEN_TOKEN_DIGESTS: frozenset[str] = frozenset(
    {
        "cdd6fae38d99fe92",
        "03ae8ae29b6d1202",
        "ea76c2793b0aa558",
        "80afd60d32128d17",
        "ac539cd582bdbbd4",
        "33bdef3a88741e8e",
        "8d4fa0447baace7e",
        "aa7c0b8f40f069f3",
        "ef4d14f0d815b440",
        "32e6e49103870a6f",
    }
)

_TOKEN_RE = re.compile(r"[a-z][a-z0-9]{4,}")


def _resolve_python_relative_layer(path: Path, level: int, module: str | None) -> list[str]:
    """Resolve a Python relative import (`level > 0`) to target module path segments under `apcore_kit`."""
    pkg_root = REPO_ROOT / "python" / "src" / "apcore_kit"
    rel_parts = list(path.relative_to(pkg_root).parts)
    # Current package parts (excluding filename, or keeping parent dir for __init__.py).
    pkg_parts = rel_parts[:-1]
    ascend = level - 1
    if ascend > len(pkg_parts):
        return []
    base = pkg_parts[: len(pkg_parts) - ascend]
    if module:
        base.extend(module.split("."))
    return base


def check_python_layer(layer: str, violations: list[str]) -> None:
    layer_dir = REPO_ROOT / "python" / "src" / "apcore_kit" / layer
    if not layer_dir.exists():
        if layer == "packs":
            return
        violations.append(f"[python] missing layer directory: {layer_dir}")
        return

    forbidden = FORBIDDEN_LAYERS[layer]
    for path in sorted(layer_dir.rglob("*.py")):
        text = path.read_text(encoding="utf-8")
        tree = ast.parse(text, filename=str(path))
        rel = path.relative_to(REPO_ROOT)

        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    parts = alias.name.split(".")
                    if len(parts) >= 2 and parts[0] == "apcore_kit" and parts[1] in forbidden:
                        violations.append(f"[python DAG] {rel}:{node.lineno} imports forbidden layer '{parts[1]}'")
            elif isinstance(node, ast.ImportFrom):
                if node.level > 0:
                    resolved = _resolve_python_relative_layer(path, node.level, node.module)
                    if resolved and resolved[0] in forbidden:
                        violations.append(
                            f"[python DAG] {rel}:{node.lineno} relative-imports forbidden layer '{resolved[0]}'"
                        )
                    elif not resolved:
                        for alias in node.names:
                            if alias.name in forbidden:
                                violations.append(
                                    f"[python DAG] {rel}:{node.lineno} relative-imports forbidden layer '{alias.name}'"
                                )
                    continue

                mod = node.module or ""
                parts = mod.split(".") if mod else []
                if parts == ["apcore_kit"]:
                    for alias in node.names:
                        if alias.name in forbidden:
                            violations.append(
                                f"[python DAG] {rel}:{node.lineno} imports forbidden layer '{alias.name}' from package root"
                            )
                if len(parts) >= 2 and parts[0] == "apcore_kit" and parts[1] in forbidden:
                    violations.append(f"[python DAG] {rel}:{node.lineno} imports forbidden layer '{parts[1]}'")
                if parts and parts[0] == "apcore":
                    for alias in node.names:
                        if alias.name.startswith("_"):
                            violations.append(
                                f"[python private core] {rel}:{node.lineno} imports private '{mod}.{alias.name}'"
                            )
                if len(parts) >= 2 and parts[0] == "apcore" and parts[1] in MIGRATED_APCORE_MODULES:
                    violations.append(
                        f"[python migrated-out] {rel}:{node.lineno} imports migrated module '{mod}'"
                    )
                if parts == ["apcore"]:
                    for alias in node.names:
                        if alias.name in {"Config", "ACL", "ACLRule", "AsyncTaskManager", "BindingLoader"}:
                            violations.append(
                                f"[python migrated-out] {rel}:{node.lineno} imports migrated symbol '{alias.name}' from apcore"
                            )

        check_text_hygiene(rel, text, violations)


def check_typescript_layer(layer: str, violations: list[str]) -> None:
    layer_dir = REPO_ROOT / "typescript" / "src" / layer
    if not layer_dir.exists():
        if layer == "packs":
            return
        violations.append(f"[typescript] missing layer directory: {layer_dir}")
        return

    # Only the Node build entry may depend on the schema compiler.
    forbidden = set(FORBIDDEN_LAYERS) if layer == "schema" else FORBIDDEN_LAYERS[layer] | {"schema"}
    import_re = re.compile(r"""(?:from|import)\s+["']([^"']+)["']""")
    for path in sorted(layer_dir.rglob("*.ts")):
        text = path.read_text(encoding="utf-8")
        rel = path.relative_to(REPO_ROOT)

        for lineno, line in enumerate(text.splitlines(), start=1):
            for match in import_re.finditer(line):
                spec = match.group(1)
                if spec.startswith("apcore-js/"):
                    migrated = spec[len("apcore-js/"):].split("/", 1)[0]
                    if migrated in MIGRATED_APCORE_MODULES:
                        violations.append(
                            f"[ts migrated-out] {rel}:{lineno} imports migrated module '{spec}'"
                        )
                for forb in forbidden:
                    if spec == f"apcore-kit/{forb}" or spec.startswith(f"apcore-kit/{forb}/"):
                        violations.append(f"[ts DAG] {rel}:{lineno} imports forbidden layer '{forb}' via '{spec}'")
                    if spec.startswith("../") and (
                        spec.endswith(f"/{forb}") or f"/{forb}/" in spec
                    ):
                        violations.append(f"[ts DAG] {rel}:{lineno} relative-imports forbidden layer '{forb}' via '{spec}'")

        check_text_hygiene(rel, text, violations)


def _strip_rust_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.DOTALL)
    return "\n".join(re.sub(r"//.*$", "", line) for line in text.splitlines())


def check_rust_layer(layer: str, violations: list[str]) -> None:
    layer_dir = REPO_ROOT / "rust" / "src" / layer
    if not layer_dir.exists():
        if layer in {"packs", "toolkit"}:
            return
        violations.append(f"[rust] missing layer directory: {layer_dir}")
        return

    forbidden = FORBIDDEN_LAYERS[layer]
    single_use_re = re.compile(r"\bcrate::([a-zA-Z0-9_]+)\b")
    grouped_use_re = re.compile(r"\bcrate::\{([^}]*)\}", flags=re.DOTALL)

    for path in sorted(layer_dir.rglob("*.rs")):
        raw = path.read_text(encoding="utf-8")
        cleaned = _strip_rust_comments(raw)
        rel = path.relative_to(REPO_ROOT)

        for lineno, line in enumerate(cleaned.splitlines(), start=1):
            for match in single_use_re.finditer(line):
                target = match.group(1)
                if target in forbidden:
                    violations.append(f"[rust DAG] {rel}:{lineno} references forbidden crate layer '{target}'")
            for match in re.finditer(r"\bapcore::([a-zA-Z0-9_]+)", line):
                target = match.group(1)
                if target in MIGRATED_APCORE_MODULES:
                    violations.append(f"[rust migrated-out] {rel}:{lineno} imports migrated module 'apcore::{target}'")

        for match in grouped_use_re.finditer(cleaned):
            body = match.group(1)
            for item in body.split(","):
                head = item.strip().split("::", 1)[0].split(" ", 1)[0].strip()
                if head in forbidden:
                    lineno = cleaned[: match.start()].count("\n") + 1
                    violations.append(f"[rust DAG] {rel}:{lineno} grouped-imports forbidden crate layer '{head}'")

        check_text_hygiene(rel, raw, violations)


def _parse_cargo_features(text: str) -> dict[str, list[str]]:
    """Minimal dependency-free TOML parser for the `[features]` table in `Cargo.toml`."""
    features: dict[str, list[str]] = {}
    in_features = False
    cur_key: str | None = None
    buf = ""
    for raw_line in text.splitlines():
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            in_features = line == "[features]"
            cur_key = None
            buf = ""
            continue
        if not in_features:
            continue
        if cur_key is None:
            if "=" not in line:
                continue
            k, v = line.split("=", 1)
            cur_key = k.strip().strip('"')
            buf = v.strip()
        else:
            buf += " " + line
        if "[" in buf and "]" in buf:
            items = re.findall(r'"([^"]+)"', buf)
            features[cur_key] = items
            cur_key = None
            buf = ""
    return features


def check_rust_cargo_features(violations: list[str]) -> None:
    cargo_path = REPO_ROOT / "rust" / "Cargo.toml"
    if not cargo_path.exists():
        violations.append(f"[rust Cargo.toml] missing manifest: {cargo_path}")
        return

    features = _parse_cargo_features(cargo_path.read_text(encoding="utf-8"))
    outgoing_core = {
        "apcore/config", "apcore/discovery", "apcore/events", "apcore/events-file",
        "apcore/full", "apcore/observability", "apcore/sys-modules",
    }
    for feature, dependencies in features.items():
        for dependency in dependencies:
            if dependency in outgoing_core:
                violations.append(f"[rust Cargo.toml] feature '{feature}' enables outgoing Core feature '{dependency}'")
    if "packs" in features:
        violations.append("[rust Cargo.toml] Packs is deferred and must not be a production feature")
    cargo_rules = {layer: rules for layer, rules in FORBIDDEN_LAYERS.items() if layer != "packs"}
    cargo_rules["mcp"] = cargo_rules["mcp"] | {"config", "runtime", "ops", "toolkit", "mcp-host", "mcp-openai"}
    cargo_rules["a2a"] = cargo_rules["a2a"] | {"config", "runtime", "ops", "toolkit", "a2a-host"}
    cargo_rules["cli"] = cargo_rules["cli"] | {"config", "runtime", "ops", "toolkit", "cli-host"}
    cargo_rules["cli-host"] = FORBIDDEN_LAYERS["cli"]
    cargo_rules["mcp-host"] = FORBIDDEN_LAYERS["mcp"] | {"mcp-openai"}
    cargo_rules["mcp-openai"] = FORBIDDEN_LAYERS["mcp"] | {"mcp-host", "ops", "runtime"}
    for layer, forbidden in cargo_rules.items():
        if layer not in features:
            violations.append(f"[rust Cargo.toml] missing feature '{layer}'")
            continue
        # Compute transitive closure of local Cargo feature edges.
        visited: set[str] = set()
        stack = list(features[layer])
        while stack:
            dep = stack.pop()
            if dep in visited:
                continue
            visited.add(dep)
            if dep in forbidden:
                violations.append(f"[rust Cargo.toml DAG] feature '{layer}' transitively enables forbidden feature '{dep}'")
            if dep in features:
                stack.extend(features[dep])


def check_text_hygiene(rel: Path, text: str, violations: list[str]) -> None:
    for label, pattern in RETIRED_PATTERNS:
        if pattern.search(text):
            violations.append(f"[retired subsystem] {rel} contains retired symbol '{label}'")

    check_downstream_tokens(rel, text, violations)


def check_downstream_tokens(rel: Path, text: str, violations: list[str]) -> None:
    seen_hits: set[str] = set()
    for token in _TOKEN_RE.findall(text.lower()):
        digest = hashlib.sha256(token.encode("utf-8")).hexdigest()[:16]
        if digest in FORBIDDEN_TOKEN_DIGESTS and digest not in seen_hits:
            seen_hits.add(digest)
            violations.append(f"[downstream leak] {rel} contains prohibited downstream identifier (digest {digest})")


def check_assets(violations: list[str]) -> None:
    for root in (
        REPO_ROOT / "schemas",
        REPO_ROOT / "conformance" / "config",
        REPO_ROOT / "conformance" / "runtime",
        REPO_ROOT / "conformance" / "ops",
    ):
        if not root.exists():
            violations.append(f"[assets] missing directory: {root}")
            continue
        for path in sorted(root.rglob("*.json")):
            text = path.read_text(encoding="utf-8")
            rel = path.relative_to(REPO_ROOT)
            check_downstream_tokens(rel, text, violations)
            if root.name == "schemas":
                for label, pattern in RETIRED_PATTERNS:
                    if pattern.search(text):
                        violations.append(f"[retired schema] {rel} contains retired symbol '{label}'")


def main() -> int:
    violations: list[str] = []
    for layer in (
        "config",
        "runtime",
        "ops",
        "toolkit",
        "packs",
        "app",
        "mcp",
        "a2a",
        "cli",
    ):
        check_python_layer(layer, violations)
        check_typescript_layer(layer, violations)
        check_rust_layer(layer, violations)
    check_typescript_layer("schema", violations)
    check_rust_cargo_features(violations)
    check_assets(violations)
    check_downstream_tokens(Path("scripts/check-layer-dag.py"), Path(__file__).read_text(encoding="utf-8"), violations)

    if violations:
        print(f"DAG & hygiene check FAILED with {len(violations)} violation(s):", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    print("DAG & hygiene check PASSED (Python, TypeScript, Rust host layers + Cargo features + schemas + conformance assets).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
