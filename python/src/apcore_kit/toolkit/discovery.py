"""Minimal explicit bounded filesystem discovery for ``apcore_kit.toolkit``.

Provides ``scan_extensions``, ``scan_multi_root``, and ``FilesystemDiscoverer``
with strict root confinement and zero retired reflection magic
(no ``multi_class``, ``entry_point`` guessing, ``dependencies`` graph, or OS
file watcher).
"""

from __future__ import annotations

import asyncio
import importlib.util
import inspect
import logging
import os
import sys
from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass
from pathlib import Path, PurePath
from types import ModuleType
from typing import TYPE_CHECKING, Any

from apcore.errors import ErrorCodes, InvalidInputError
from apcore.registry.validation import validate_module_id
from apcore.utils.pattern import match_glob

from apcore_kit._internal.exact_numbers import require_exact_runtime
from apcore_kit.toolkit.schema_loader import load_metadata_file

if TYPE_CHECKING:
    from apcore.registry import Registry

    from apcore_kit.config import Config

__all__ = [
    "DefaultDiscoverer",
    "DiscoveredModule",
    "FilesystemDiscoverer",
    "ModuleLoader",
    "create_discovery_registry",
    "load_id_map",
    "load_module_from_file",
    "scan_extensions",
    "scan_multi_root",
]

logger = logging.getLogger(__name__)

_SKIP_DIR_NAMES = frozenset({"__pycache__", "node_modules"})
_SKIP_FILE_SUFFIXES = frozenset({".pyc"})


@dataclass
class DiscoveredModule:
    """Intermediate representation of a discovered module file."""

    file_path: Path
    canonical_id: str
    meta_path: Path | None = None
    namespace: str | None = None


def _ignored_entry(name: str, patterns: Sequence[str]) -> bool:
    return (
        name.startswith((".", "_"))
        or name in _SKIP_DIR_NAMES
        or any(match_glob(pattern, name) for pattern in patterns)
    )


def _companion_metadata_path(module_path: Path, root: Path, follow_symlinks: bool) -> Path | None:
    candidate = module_path.with_name(f"{module_path.stem}_meta.yaml")
    if (candidate.is_symlink() and not follow_symlinks) or not candidate.is_file():
        return None
    resolved = candidate.resolve()
    if not resolved.is_relative_to(root):
        logger.warning("Metadata companion target outside extension root, skipping: %s -> %s", candidate, resolved)
        return None
    return resolved


def load_id_map(path: str | Path) -> dict[str, dict[str, Any]]:
    """Load an optional ``id_map.yaml`` file mapping relative paths to module ID overrides."""
    import yaml

    p = Path(path)
    if not p.is_file():
        raise FileNotFoundError(f"ID map file not found: {p}")
    raw = yaml.safe_load(p.read_text(encoding="utf-8"))
    if raw is None:
        return {}
    if not isinstance(raw, dict):
        raise ValueError(f"ID map file {p} must be a YAML mapping")
    result: dict[str, dict[str, Any]] = {}
    if "mappings" in raw:
        mappings = raw["mappings"]
        if not isinstance(mappings, list):
            raise ValueError(f"ID map file {p} must contain a 'mappings' list")
        for entry in mappings:
            if not isinstance(entry, dict) or not isinstance(entry.get("file"), str) or not entry["file"]:
                logger.warning("ID map entry missing 'file' field, skipping")
                continue
            file = entry["file"]
            result[file] = {"id": entry.get("id", file)}
        return result
    for key, val in raw.items():
        if isinstance(val, str):
            result[str(key)] = {"id": val}
        elif isinstance(val, dict) and isinstance(val.get("id"), str):
            result[str(key)] = dict(val)
    return result


def scan_extensions(
    root: str | Path,
    max_depth: int = 8,
    follow_symlinks: bool = False,
    ignore_patterns: Sequence[str] | None = None,
) -> list[DiscoveredModule]:
    """Recursively scan an extensions directory for Python module files within *max_depth*."""
    root_path = Path(root)
    if not root_path.exists():
        raise FileNotFoundError(f"Extensions root does not exist: {root_path}")
    resolved_root = root_path.resolve()

    patterns = [p for p in (ignore_patterns or ()) if p]
    visited_real_paths: set[Path] = {resolved_root}
    results: list[DiscoveredModule] = []
    seen_ids: dict[str, Path] = {}
    seen_ids_lower: dict[str, str] = {}

    def _scan_dir(dir_path: Path, depth: int) -> None:
        if depth > max_depth:
            logger.info("Max depth %d exceeded at %s, skipping", max_depth, dir_path)
            return

        try:
            entries = sorted(os.scandir(dir_path), key=lambda e: e.name)
        except OSError as exc:
            logger.error("OS error scanning %s: %s", dir_path, exc)
            return

        for entry in entries:
            name = entry.name
            if _ignored_entry(name, patterns):
                continue

            try:
                is_dir = entry.is_dir(follow_symlinks=follow_symlinks)
                is_file = entry.is_file(follow_symlinks=follow_symlinks)
                is_symlink = entry.is_symlink()
            except OSError as exc:
                logger.error("OS error accessing %s: %s", entry.path, exc)
                continue

            entry_path = Path(entry.path)

            if is_symlink:
                if not follow_symlinks:
                    continue
                real = entry_path.resolve()
                if not real.is_relative_to(resolved_root):
                    logger.warning("Symlink target outside extension root, skipping: %s -> %s", entry_path, real)
                    continue

            if is_dir:
                if is_symlink:
                    real = entry_path.resolve()
                    if real in visited_real_paths:
                        logger.warning("Symlink cycle detected at %s -> %s, skipping", entry_path, real)
                        continue
                    visited_real_paths.add(real)
                _scan_dir(entry_path, depth + 1)
            elif is_file:
                suffix = Path(name).suffix
                if suffix in _SKIP_FILE_SUFFIXES or suffix != ".py":
                    continue

                real_file = entry_path.resolve()
                if real_file in visited_real_paths:
                    continue
                if not real_file.is_relative_to(resolved_root):
                    logger.warning("Resolved path escapes extension root, skipping: %s", entry_path)
                    continue
                visited_real_paths.add(real_file)

                rel = real_file.relative_to(resolved_root)
                canonical_id = str(rel.with_suffix("")).replace(os.sep, ".")

                if canonical_id in seen_ids:
                    logger.error(
                        "Duplicate module ID '%s' at %s, already found at %s. Skipping.",
                        canonical_id,
                        entry_path,
                        seen_ids[canonical_id],
                    )
                    continue

                lower_id = canonical_id.lower()
                if lower_id in seen_ids_lower and seen_ids_lower[lower_id] != canonical_id:
                    logger.warning(
                        "Case collision: '%s' and '%s' differ only by case",
                        canonical_id,
                        seen_ids_lower[lower_id],
                    )

                dm = DiscoveredModule(
                    file_path=real_file,
                    canonical_id=canonical_id,
                    meta_path=_companion_metadata_path(real_file, resolved_root, follow_symlinks),
                    namespace=None,
                )
                seen_ids[canonical_id] = real_file
                seen_ids_lower[lower_id] = canonical_id
                results.append(dm)

    _scan_dir(resolved_root, depth=1)
    return results


def scan_multi_root(
    roots: Sequence[dict[str, Any]],
    max_depth: int = 8,
    follow_symlinks: bool = False,
    ignore_patterns: Sequence[str] | None = None,
) -> list[DiscoveredModule]:
    """Scan multiple extension roots with explicit namespace prefixing."""
    all_results: list[DiscoveredModule] = []
    seen_namespaces: set[str] = set()
    resolved_roots: list[tuple[str | Path, str]] = []

    for entry in roots:
        root_path = entry["root"]
        namespace = str(entry.get("namespace") or Path(root_path).name)
        if namespace in seen_namespaces:
            raise ValueError(f"Duplicate namespace: '{namespace}'")
        seen_namespaces.add(namespace)
        resolved_roots.append((root_path, namespace))

    for root_path, namespace in resolved_roots:
        modules = scan_extensions(
            root_path,
            max_depth=max_depth,
            follow_symlinks=follow_symlinks,
            ignore_patterns=ignore_patterns,
        )
        for m in modules:
            all_results.append(
                DiscoveredModule(
                    file_path=m.file_path,
                    canonical_id=f"{namespace}.{m.canonical_id}",
                    meta_path=m.meta_path,
                    namespace=namespace,
                )
            )

    return all_results


class FilesystemDiscoverer:
    """Bounded explicit filesystem discoverer for extension roots."""

    def __init__(
        self,
        roots: Sequence[str | Path | dict[str, Any]] | None = None,
        *,
        config: Config | None = None,
        max_depth: int = 8,
        follow_symlinks: bool = False,
        ignore_patterns: Sequence[str] | None = None,
        id_map_path: str | Path | None = None,
    ) -> None:
        self._config = config
        self._explicit_roots = roots is not None
        self._roots = self._normalize_roots(roots, config)
        self._max_depth = (
            int(config.get("extensions.max_depth", max_depth))
            if config is not None
            else max_depth
        )
        self._follow_symlinks = (
            bool(config.get("extensions.follow_symlinks", follow_symlinks))
            if config is not None
            else follow_symlinks
        )
        cfg_ignores = config.get("extensions.ignore_patterns") if config is not None else None
        self._ignore_patterns = list(ignore_patterns) if ignore_patterns is not None else list(cfg_ignores or [])
        self._id_map = self._resolve_id_map(config, id_map_path)

    @staticmethod
    def _normalize_roots(
        roots: Sequence[str | Path | dict[str, Any]] | None,
        config: Config | None,
    ) -> list[dict[str, Any]]:
        if roots is not None:
            normalized: list[dict[str, Any]] = []
            for item in roots:
                if isinstance(item, (str, Path)):
                    normalized.append({"root": str(item)})
                elif isinstance(item, dict) and item.get("root"):
                    entry: dict[str, Any] = {"root": str(item["root"])}
                    if item.get("namespace"):
                        entry["namespace"] = str(item["namespace"])
                    normalized.append(entry)
            return normalized

        if config is not None:
            declared = config.get("extensions.roots")
            if isinstance(declared, list):
                entries: list[dict[str, Any]] = []
                for item in declared:
                    if isinstance(item, str) and item.strip():
                        entries.append({"root": config.resolve_path(item), "namespace": Path(item).name})
                    elif isinstance(item, dict) and item.get("root"):
                        root_val = str(item["root"])
                        entries.append(
                            {
                                "root": config.resolve_path(root_val),
                                "namespace": item.get("namespace") or Path(root_val).name,
                            }
                        )
                if entries:
                    return entries
            ext_root = config.get("extensions.root") or config.get_default("extensions.root") or "./extensions"
            return [{"root": config.resolve_path(str(ext_root))}]

        return [{"root": "./extensions"}]

    @staticmethod
    def _resolve_id_map(config: Config | None, explicit_path: str | Path | None) -> dict[str, dict[str, Any]]:
        path = explicit_path
        if path is None and config is not None:
            cfg_path = config.get("id_map.overrides")
            if isinstance(cfg_path, str) and cfg_path.strip():
                path = config.resolve_path(cfg_path)
        return load_id_map(path) if path is not None else {}

    def scan(self, path_filter: str | Sequence[str] | None = None) -> list[DiscoveredModule]:
        """Scan configured roots, apply optional path filter and ID overrides, and reject ``ephemeral.*``."""
        has_namespace = any("namespace" in r for r in self._roots)
        if len(self._roots) > 1 or has_namespace:
            discovered = scan_multi_root(
                self._roots,
                max_depth=self._max_depth,
                follow_symlinks=self._follow_symlinks,
                ignore_patterns=self._ignore_patterns,
            )
        else:
            discovered = scan_extensions(
                self._roots[0]["root"],
                max_depth=self._max_depth,
                follow_symlinks=self._follow_symlinks,
                ignore_patterns=self._ignore_patterns,
            )

        self._reject_ephemeral(discovered)
        if path_filter is not None:
            discovered = self._apply_path_filter(discovered, path_filter)
        self._apply_id_map_overrides(discovered)
        return discovered

    def load_companion_metadata(self, candidate: DiscoveredModule) -> dict[str, Any]:
        """Load companion ``*_meta.yaml`` metadata for *candidate*, or return an empty dict."""
        if candidate.meta_path is None:
            return {}
        return load_metadata_file(candidate.meta_path)

    @staticmethod
    def _reject_ephemeral(discovered: Sequence[DiscoveredModule]) -> None:
        bad = sorted(
            {
                dm.canonical_id
                for dm in discovered
                if isinstance(dm.canonical_id, str)
                and (dm.canonical_id == "ephemeral" or dm.canonical_id.startswith("ephemeral."))
            }
        )
        if bad:
            raise InvalidInputError(
                message=f"Filesystem discovery produced reserved 'ephemeral.*' module ID(s): {bad}",
                code=ErrorCodes.INVALID_MODULE_ID,
            )

    def _apply_path_filter(
        self,
        discovered: list[DiscoveredModule],
        path_filter: str | Sequence[str],
    ) -> list[DiscoveredModule]:
        patterns = [path_filter] if isinstance(path_filter, str) else list(path_filter)
        if not patterns:
            return discovered
        resolved_roots = [Path(r["root"]).resolve() for r in self._roots]

        def _matches(path: Path) -> bool:
            candidates: list[PurePath] = [PurePath(str(path))]
            for root in resolved_roots:
                try:
                    candidates.append(PurePath(str(path.relative_to(root))))
                except ValueError:
                    continue
            return any(cand.match(pat) for cand in candidates for pat in patterns)

        return [dm for dm in discovered if _matches(dm.file_path)]

    def _apply_id_map_overrides(self, discovered: list[DiscoveredModule]) -> None:
        if not self._id_map:
            return
        resolved_roots = [Path(r["root"]).resolve() for r in self._roots]
        for dm in discovered:
            rel_path: str | None = None
            for root in resolved_roots:
                try:
                    rel_path = dm.file_path.relative_to(root).as_posix()
                    break
                except ValueError:
                    continue
            if rel_path and rel_path in self._id_map:
                dm.canonical_id = self._id_map[rel_path]["id"]
        self._reject_ephemeral(discovered)


# ---------------------------------------------------------------------------
# Minimal explicit module loading
# ---------------------------------------------------------------------------

ModuleLoader = Callable[[Path, dict[str, Any] | None], Any]


def _module_like(candidate: Any) -> bool:
    """Return True when *candidate* looks like a live APCore module instance."""
    return candidate is not None and callable(getattr(candidate, "execute", None)) and hasattr(candidate, "input_schema")


def _module_class(candidate: Any) -> bool:
    """Return True when *candidate* is a class implementing the module contract."""
    return (
        inspect.isclass(candidate)
        and callable(getattr(candidate, "execute", None))
        and hasattr(candidate, "input_schema")
        and hasattr(candidate, "output_schema")
    )


def _is_exported_class(candidate: Any, module_name: str) -> bool:
    return inspect.isclass(candidate) and getattr(candidate, "__module__", None) == module_name


def _resolve_module_from_namespace(loaded: ModuleType, meta: dict[str, Any] | None) -> Any:
    for attr in ("module", "default", "MODULE"):
        candidate = getattr(loaded, attr, None)
        if _module_like(candidate):
            return candidate
        if isinstance(candidate, type) and _module_class(candidate) and getattr(candidate, "__module__", None) == loaded.__name__:
            return candidate()

    if meta and isinstance(meta.get("entry_point"), str):
        class_name = meta["entry_point"].split(":")[-1]
        cls = getattr(loaded, class_name, None)
        if cls is None or not _module_class(cls):
            raise InvalidInputError(
                message=f"Entry point class '{class_name}' not found in {loaded.__name__}",
                code=ErrorCodes.MODULE_LOAD_ERROR,
            )
        return cls()

    candidates = [
        obj
        for name, obj in inspect.getmembers(loaded)
        if _is_exported_class(obj, loaded.__name__) and _module_class(obj)
    ]
    if len(candidates) == 1:
        return candidates[0]()
    if not candidates:
        return None
    names = sorted(cls.__name__ for cls in candidates)
    raise InvalidInputError(
        message=f"Ambiguous entry point: multiple module classes found: {names}",
        code=ErrorCodes.MODULE_LOAD_ERROR,
    )


def load_module_from_file(file_path: str | Path, meta: dict[str, Any] | None = None) -> Any:
    """Import a single Python module file and return its live module instance.

    Only explicit ``module`` / ``default`` / ``MODULE`` bindings or a single
    locally declared module class are accepted. Import failures propagate as
    ``MODULE_LOAD_ERROR`` to the caller so discovery can skip the candidate.
    """
    path = Path(file_path)
    module_name = f"apcore_kit_discovery_{abs(hash(path.resolve()))}"
    spec = importlib.util.spec_from_file_location(module_name, path)
    if spec is None or spec.loader is None:
        raise InvalidInputError(
            message=f"Unable to create an import spec for {path}",
            code=ErrorCodes.MODULE_LOAD_ERROR,
        )
    loaded = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = loaded
    try:
        spec.loader.exec_module(loaded)
        return _resolve_module_from_namespace(loaded, meta)
    except InvalidInputError:
        raise
    except Exception as exc:  # noqa: BLE001 - surfaced as a discovery diagnostic
        raise InvalidInputError(
            message=f"Failed to load module candidate '{path}': {exc}",
            code=ErrorCodes.MODULE_LOAD_ERROR,
        ) from exc
    finally:
        sys.modules.pop(module_name, None)


class DefaultDiscoverer(FilesystemDiscoverer):
    """Load module entry points from host-owned filesystem roots."""

    def __init__(
        self,
        roots: Sequence[str | Path | dict[str, Any]] | None = None,
        *,
        config: Config | None = None,
        module_loader: ModuleLoader | None = None,
        path_filter: str | Sequence[str] | None = None,
        **kwargs: Any,
    ) -> None:
        super().__init__(roots, config=config, **kwargs)
        self._path_filter = path_filter
        self._module_loader = module_loader or (
            lambda path, meta: load_module_from_file(path, meta)
        )

    def discover(self, roots: list[str] | None = None) -> list[dict[str, Any]]:
        """Load explicit modules from *roots* (or the configured roots)."""
        discoverer = self
        if roots and not self._explicit_roots and self._config is None:
            discoverer = DefaultDiscoverer(
                list(roots),
                config=self._config,
                module_loader=self._module_loader,
                max_depth=self._max_depth,
                follow_symlinks=self._follow_symlinks,
                ignore_patterns=list(self._ignore_patterns),
            )
            discoverer._id_map = self._id_map

        return [{"module_id": module_id, "module": module} for module_id, module, _ in discoverer._load_candidates()]

    def register_into(self, registry: Registry) -> int:
        """Load candidates and register each valid module through Core's public API."""
        count = 0
        for module_id, module, metadata in self._load_candidates():
            try:
                version = metadata.get("version") if metadata else None
                require_exact_runtime(module)
                registry.register(module_id, module, version=version, metadata=metadata)
            except Exception as exc:  # noqa: BLE001 - preserve independent candidate registration
                logger.warning("Failed to register discovered module '%s': %s", module_id, exc)
            else:
                count += 1
        return count

    async def register_into_async(self, registry: Registry) -> int:
        """Load files off the event loop and register modules with async lifecycle hooks."""
        candidates = await asyncio.to_thread(lambda: list(self._load_candidates()))
        count = 0
        for module_id, module, metadata in candidates:
            try:
                version = metadata.get("version") if metadata else None
                require_exact_runtime(module)
                await registry.register_async(module_id, module, version=version, metadata=metadata)
            except Exception as exc:  # noqa: BLE001 - preserve independent candidate registration
                logger.warning("Failed to register discovered module '%s': %s", module_id, exc)
            else:
                count += 1
        return count

    def _load_candidates(self) -> Iterator[tuple[str, Any, dict[str, Any] | None]]:
        for candidate in self.scan(self._path_filter):
            try:
                validate_module_id(candidate.canonical_id)
                meta = self.load_companion_metadata(candidate) if candidate.meta_path else None
                module = self._module_loader(candidate.file_path, meta)
            except Exception as exc:  # noqa: BLE001 - one bad file must not abort discovery
                logger.warning("Failed to load module candidate '%s': %s", candidate.file_path, exc)
                continue
            if module is None:
                logger.warning("No explicit module entry point found in '%s'", candidate.file_path)
                continue
            yield candidate.canonical_id, module, meta


def create_discovery_registry(
    roots: Sequence[str | Path | dict[str, Any]] | None = None,
    *,
    config: Config | None = None,
    module_loader: ModuleLoader | None = None,
    path_filter: str | Sequence[str] | None = None,
    **kwargs: Any,
) -> Registry:
    """Build a Core ``Registry`` populated through :class:`DefaultDiscoverer`."""
    from apcore.registry import Registry

    discoverer = DefaultDiscoverer(
        roots, config=config, module_loader=module_loader, path_filter=path_filter, **kwargs
    )
    registry = Registry()
    discoverer.register_into(registry)
    return registry
