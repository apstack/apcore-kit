"""Static layer-DAG and zero-private-Core-coupling checks for Python sources."""

from __future__ import annotations

import ast
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src" / "apcore_kit"

FORBIDDEN_LAYERS: dict[str, set[str]] = {
    "config": {"runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"},
    "runtime": {"config", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"},
    "ops": {"toolkit", "packs", "app", "mcp", "a2a", "cli"},
    "toolkit": {"runtime", "ops", "packs", "app", "mcp", "a2a", "cli"},
    "packs": {"config", "runtime", "ops", "app", "mcp", "a2a", "cli"},
    "app": {"packs", "mcp", "a2a", "cli"},
    "mcp": {"a2a", "cli", "packs", "app"},
    "a2a": {"mcp", "cli", "packs", "app"},
    "cli": {"mcp", "a2a", "packs", "app"},
    "core": {"config", "runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"},
}


def _iter_imports(path: Path) -> list[tuple[str, list[str]]]:
    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    imports: list[tuple[str, list[str]]] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                imports.append((alias.name, []))
        elif isinstance(node, ast.ImportFrom):
            module = node.module or ""
            names = [alias.name for alias in node.names]
            imports.append((module, names))
    return imports


def test_python_layer_imports_respect_forbidden_dag() -> None:
    violations: list[str] = []
    for layer, forbidden in FORBIDDEN_LAYERS.items():
        layer_dir = SRC / layer
        if not layer_dir.exists():
            continue
        for path in layer_dir.rglob("*.py"):
            for module, _ in _iter_imports(path):
                if module.startswith("apcore_kit."):
                    target = module.split(".")[1]
                    if target in forbidden:
                        violations.append(f"{path}: imports {module} (forbidden for {layer})")
    assert violations == []


def test_python_layers_do_not_import_private_core_symbols() -> None:
    violations: list[str] = []
    for layer in FORBIDDEN_LAYERS:
        layer_dir = SRC / layer
        if not layer_dir.exists():
            continue
        for path in layer_dir.rglob("*.py"):
            for module, names in _iter_imports(path):
                if module == "apcore" or module.startswith("apcore."):
                    private = [name for name in names if name.startswith("_") and name != "__version__"]
                    if private:
                        violations.append(f"{path}: imports private apcore symbol(s) {private} from {module}")
                    if any(part.startswith("_") for part in module.split(".")[1:]):
                        violations.append(f"{path}: imports private apcore module {module}")
    assert violations == []
