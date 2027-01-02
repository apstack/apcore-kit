"""BindingLoader — parse ``.binding.yaml`` files back into ``ScannedModule``.

The inverse of :class:`apcore_kit.toolkit.output.yaml_writer.YAMLWriter`. Unlike
apcore's own ``BindingLoader`` (which ``importlib.import_module`` the target
and registers a ``FunctionModule``), this loader is pure data: it parses YAML
into a list of ``ScannedModule`` objects for validation, merging, diffing, or
round-trip workflows. No code is imported.
"""

from __future__ import annotations

from apcore_kit._internal.exact_numbers import require_exact_runtime
from apcore_kit._internal.paths import resolve_physical_path

import copy
import importlib
import logging
import os
import re
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

from apcore.decorator import FunctionModule
from apcore.errors import (
    FuncMissingReturnTypeError,
    FuncMissingTypeHintError,
    SchemaParseError,
)
from apcore.module import ModuleAnnotations, ModuleExample

from apcore_kit.toolkit.errors import (
    BindingCallableNotFoundError,
    BindingFileInvalidError,
    BindingInvalidTargetError,
    BindingModuleNotFoundError,
    BindingNotCallableError,
    BindingSchemaInferenceFailedError,
    BindingSchemaModeConflictError,
)
from apcore_kit.toolkit.openai_strict import assert_openai_strict_compatible
from apcore_kit.toolkit.schema_loader import SchemaLoader
from apcore_kit.toolkit.types import ScannedModule

if TYPE_CHECKING:
    from pydantic import BaseModel

    from apcore.registry import Registry
    from apcore_kit.config import Config

logger = logging.getLogger("apcore_kit.toolkit")

_SUPPORTED_SPEC_VERSIONS = frozenset({"1.0"})
_STRICT_REQUIRED = ("module_id", "target", "input_schema", "output_schema")
_LOOSE_REQUIRED = ("module_id", "target")
_DOCUMENT_KEYS = frozenset({"spec_version", "bindings"})
# Keep this list deliberately local to the pure-data loader. These are the
# fields YAMLWriter persists, plus ``warnings``, which is a documented
# ScannedModule field preserved by this loader for inspection workflows.
# Runtime-only binding fields (for example ``auto_schema`` and ``schema_ref``)
# belong to apcore's target-loading BindingLoader and must not be accepted here.
_BINDING_ENTRY_KEYS = frozenset(
    {
        "module_id",
        "target",
        "description",
        "documentation",
        "tags",
        "version",
        "annotations",
        "examples",
        "metadata",
        "input_schema",
        "output_schema",
        "suggested_alias",
        "display",
        "warnings",
    }
)
_MAX_BINDING_FILE_SIZE = 16 * 1024 * 1024  # 16 MiB
_MAX_BINDING_FILES_PER_DIR = 10_000

#: Canonical default for ``bindings.pattern`` (apcore 0.30 ``schemas/defaults.schema.json``).
_DEFAULT_BINDING_PATTERN = "*.binding.yaml"

# Rejected-pattern reasons. The shared conformance corpus
# Keys whose presence in a metadata dict is unsafe for cross-runtime
# round-trip — they correspond to JS prototype-pollution sinks. Filter
# them at parse time so a malicious or malformed binding YAML cannot
# carry an attacker-controlled "__proto__" / "constructor" / "prototype"
# entry into downstream consumers (matches the TypeScript loader's
# PROTO_DENY guard in src/binding-parser.ts).
_FORBIDDEN_METADATA_KEYS: frozenset[str] = frozenset({"__proto__", "constructor", "prototype"})

_DIRECT_BINDING_ENTRY_KEYS = frozenset(
    {
        "module_id",
        "target",
        "description",
        "documentation",
        "input_schema",
        "output_schema",
        "auto_schema",
        "schema_ref",
        "tags",
        "version",
        "annotations",
        "resources",
        "metadata",
        "display",
    }
)
_AUTO_SCHEMA_VALID_STRINGS = frozenset({"true", "permissive", "strict"})
_SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)


def _normalize_auto_schema(value: Any) -> str | None:
    """Coerce ``auto_schema`` YAML value to ``'permissive'`` | ``'strict'`` or ``None``."""
    if value is None or value is False:
        return None
    if value is True:
        return "permissive"
    if isinstance(value, str) and value in _AUTO_SCHEMA_VALID_STRINGS:
        return "permissive" if value == "true" else value
    raise ValueError(f"auto_schema must be a boolean or one of {sorted(_AUTO_SCHEMA_VALID_STRINGS)}; got {value!r}")


def _detect_schema_modes(binding: dict[str, Any]) -> list[str]:
    modes: list[str] = []
    if "auto_schema" in binding:
        modes.append("auto_schema")
    if "input_schema" in binding or "output_schema" in binding:
        modes.append("input_schema/output_schema")
    if "schema_ref" in binding:
        modes.append("schema_ref")
    return modes


def _binding_models(
    schema_loader: SchemaLoader,
    document: dict[str, Any],
    file_path: str,
) -> tuple[type[BaseModel], type[BaseModel]]:
    require_exact_runtime(document)
    models: list[type[BaseModel]] = []
    for field, name in (("input_schema", "InputModel"), ("output_schema", "OutputModel")):
        schema = document.get(field, {})
        if not isinstance(schema, dict):
            raise BindingFileInvalidError(file_path=file_path, reason=f"'{field}' must be a mapping")
        try:
            models.append(schema_loader.generate_model(schema, name, validate_source=True))
        except SchemaParseError:
            raise BindingFileInvalidError(file_path=file_path, reason=f"'{field}' contains an invalid schema") from None
    return models[0], models[1]


def _schema_ref_path(
    reference: Any,
    binding_dir: Path,
    config: Config | None,
    file_path: str,
) -> Path:
    confined_err = BindingFileInvalidError(
        file_path=file_path,
        reason="schema_ref must resolve inside an allowed schema directory",
    )
    if not isinstance(reference, str) or not reference.strip():
        raise BindingFileInvalidError(file_path=file_path, reason="schema_ref must be a non-empty relative path")
    ref = Path(reference)
    if ref.is_absolute() or ref.drive:
        raise BindingFileInvalidError(file_path=file_path, reason="schema_ref must be a non-empty relative path")

    try:
        ref_path = (binding_dir / ref).resolve()
        if config is None:
            sibling = binding_dir.parent / "schemas"
            allowed_root = sibling.resolve()
            if allowed_root != sibling:
                allowed_root = binding_dir
        else:
            default_root = config.get_default("schema.root") or "./schemas"
            allowed_root = Path(resolve_physical_path(config.resolve_path(str(config.get("schema.root", default_root) or default_root))))
    except (OSError, RuntimeError, ValueError):
        raise confined_err from None
    if not (ref_path.is_relative_to(binding_dir) or ref_path.is_relative_to(allowed_root)):
        raise confined_err
    return ref_path


def _validate_binding_limits(entry: dict[str, Any], config: Config | None, *, file_path: str) -> None:
    if config is None:
        return
    for field, key in (
        ("description", "validation.binding.description_max_length"),
        ("documentation", "validation.binding.documentation_max_length"),
    ):
        max_length = config.get(key)
        value = entry.get(field)
        if max_length is None or not isinstance(value, str):
            continue
        if not isinstance(max_length, int) or isinstance(max_length, bool) or max_length < 0:
            continue
        if len(value) > max_length:
            raise BindingFileInvalidError(
                file_path=file_path,
                reason=(
                    f"binding '{entry.get('module_id', '<unknown>')}' field '{field}' is "
                    f"{len(value)} characters, over the {max_length} configured by {key}"
                ),
            )

    tags_pattern = config.get("validation.binding.tags_pattern")
    tags = entry.get("tags")
    if isinstance(tags_pattern, str) and tags_pattern and isinstance(tags, list):
        try:
            compiled = re.compile(tags_pattern)
        except re.error as exc:
            raise BindingFileInvalidError(
                file_path=file_path,
                reason=f"validation.binding.tags_pattern {tags_pattern!r} does not compile ({exc})",
            ) from exc
        for tag in tags:
            if isinstance(tag, str) and compiled.search(tag) is None:
                raise BindingFileInvalidError(
                    file_path=file_path,
                    reason=(
                        f"binding '{entry.get('module_id', '<unknown>')}' tag {tag!r} does not "
                        f"match validation.binding.tags_pattern {tags_pattern!r}"
                    ),
                )

    if config.get("validation.binding.version_require_semver") is True:
        version = entry.get("version")
        if isinstance(version, str) and _SEMVER_RE.match(version) is None:
            raise BindingFileInvalidError(
                file_path=file_path,
                reason=(
                    f"binding '{entry.get('module_id', '<unknown>')}' version {version!r} is not "
                    "SemVer, required by validation.binding.version_require_semver"
                ),
            )


def _match_name(pattern: str, name: str) -> bool:
    """Match a file *name* against ``pattern``; the shared toolkit matcher.

    Two metacharacters are recognised — ``*`` (zero or more characters,
    including ``.``) and ``?`` (exactly one character). Everything else is a
    literal, brackets and braces included: character classes and brace
    expansion are deliberately unsupported because that is precisely where
    language glob implementations diverge. Matching is case-sensitive on
    every platform, applies no Unicode normalization, compares Python ``str``
    code points, and does not exclude leading-dot names.

    This is the normative two-pointer algorithm with single-star backtracking
    from docs/features/binding-loader.md#normative-matching-algorithm --
    O(len(pattern) x len(name)) worst case, so a pattern arriving from
    configuration cannot trigger the exponential blowup a naive recursive
    "try every split point" matcher suffers on inputs like ``*a*a*a*a*b``.

    Note:
        ``fnmatch`` and ``Path.glob`` are intentionally *not* used: both
        implement POSIX character classes, which would make
        ``[ab].binding.yaml`` match ``a.binding.yaml`` and diverge from the
        Rust and TypeScript SDKs.
    """
    p = 0
    n = 0
    star = -1
    mark = 0
    p_len = len(pattern)
    n_len = len(name)

    while n < n_len:
        if p < p_len and pattern[p] == "?":
            p += 1
            n += 1
        elif p < p_len and pattern[p] == "*":
            star = p
            mark = n
            p += 1  # consume zero characters for now
        elif p < p_len and pattern[p] == name[n]:
            p += 1
            n += 1
        elif star >= 0:
            p = star + 1
            mark += 1
            n = mark  # let the last '*' eat one more character
        else:
            return False

    while p < p_len and pattern[p] == "*":
        p += 1  # trailing stars may match nothing

    return p == p_len


def _iter_candidate_files(root: Path, *, recursive: bool) -> Iterator[Path]:
    """Yield every regular file under ``root``, without applying any name filter.

    ``recursive`` governs *which directories are traversed* — the immediate
    directory only, or the whole tree — and nothing else; name filtering is
    ``_match_name``'s job. Only regular files are yielded, so a directory
    named to look like a match (``api-b.cli.yaml/``) is never selectable and
    can never reach the reader as an ``EISDIR``.

    **The file-type check follows symlinks: it tests the target, not the
    link.** A symlink whose target is a regular file *is* yielded — dropping
    it would silently lose binding files, a data-loss-shaped regression with
    no error. A broken symlink is skipped like any other non-file. A symlink
    whose target is a *directory* is neither yielded nor descended into
    (``os.walk`` defaults to ``followlinks=False``, and such an entry is
    classified as a directory, so it never reaches ``file_names``); that is
    where cycles and tree-escape live.

    Per-entry I/O errors are best-effort: unreadable subdirectories are
    skipped rather than aborting the walk (``os.walk`` swallows them by
    default). Errors on ``root`` itself still surface to the caller.
    """
    if recursive:
        for dir_path, _dir_names, file_names in os.walk(root):
            base = Path(dir_path)
            for file_name in file_names:
                candidate = base / file_name
                # ``is_file`` follows symlinks and is False for a broken one.
                if candidate.is_file():
                    yield candidate
    else:
        for entry in root.iterdir():
            if entry.is_file():
                yield entry


def _select_files(root: Path, *, recursive: bool, pattern: str) -> list[Path]:
    """Return the files ``load`` would read from ``root``, in read order.

    Factored out of :meth:`BindingLoader.load` so the selection contract can
    be asserted directly — the shared conformance corpus checks *which paths*
    are selected, which a symlink alias makes unrecoverable from the parsed
    ``module_id`` values alone.

    ``key=str`` is load-bearing: ``sorted()`` over ``Path`` objects compares
    ``_str_normcase``, which case-folds on Windows, so ``["M.binding.yaml",
    "a.binding.yaml"]`` would come back reversed there. Rust's ``PathBuf``
    ordering and JavaScript's default string sort are already code-point
    order, so the explicit key is what keeps Python answering identically on
    every platform.
    """
    return sorted(
        (f for f in _iter_candidate_files(root, recursive=recursive) if _match_name(pattern, f.name)),
        key=str,
    )


def _safe_metadata(raw: Any) -> dict[str, Any]:
    """Return a deep-copied metadata dict with forbidden keys filtered out.

    A WARNING is logged once per forbidden key encountered so loading is
    observable without aborting parse for inputs that are otherwise valid.
    """
    if not isinstance(raw, dict):
        return {}
    cleaned: dict[str, Any] = {}
    for key, value in raw.items():
        if key in _FORBIDDEN_METADATA_KEYS:
            logger.warning(
                "BindingLoader: dropping forbidden metadata key %r (prototype-pollution guard)",
                key,
            )
            continue
        cleaned[key] = copy.deepcopy(value)
    return cleaned


class BindingLoadError(Exception):
    """Raised when a binding YAML entry cannot be parsed into a ``ScannedModule``.

    Attributes:
        file_path: Path of the binding file (``None`` when loading from pre-parsed data).
        module_id: ID of the offending binding entry (``None`` when structural error).
        missing_fields: Fields required but absent; empty when the failure is not about missing fields.
        reason: Human-readable description of the failure.
    """

    def __init__(
        self,
        reason: str,
        *,
        file_path: str | None = None,
        module_id: str | None = None,
        missing_fields: list[str] | None = None,
    ) -> None:
        self.reason = reason
        self.file_path = file_path
        self.module_id = module_id
        self.missing_fields = list(missing_fields or [])
        parts = [reason]
        if file_path:
            parts.append(f"file={file_path}")
        if module_id:
            parts.append(f"module_id={module_id}")
        if self.missing_fields:
            parts.append(f"missing={self.missing_fields}")
        super().__init__(" | ".join(parts))


@dataclass
class BindingLoader:
    """Unified ``.binding.yaml`` loader supporting both metadata-only scan and trusted direct registration.

    Metadata-only scan entry points (zero dynamic code import):
        - ``load(path)`` -> ``list[ScannedModule]``
        - ``load_data(data)`` -> ``list[ScannedModule]``

    Trusted direct callable registration entry points:
        - ``load_and_register(file_path, registry, config=None)`` -> ``list[FunctionModule]``
        - ``register_bindings(file_path, registry, config=None)`` -> ``list[FunctionModule]``
        - ``load_binding_dir(dir_path, registry, pattern=None, config=None)`` -> ``list[FunctionModule]``
    """

    trusted_package_prefixes: set[str] | frozenset[str] | None = None

    def load(
        self,
        path: str | Path,
        *,
        strict: bool = False,
        recursive: bool = False,
        pattern: str = _DEFAULT_BINDING_PATTERN,
    ) -> list[ScannedModule]:
        """Load one file, or every matching file in a directory.

        Args:
            path: File or directory path.
            strict: Enforce presence of input_schema/output_schema in every
                binding entry.
            recursive: When ``path`` is a directory, also descend into
                subdirectories. Default ``False`` preserves the flat-layout
                contract. Governs traversal depth only. Ignored when ``path``
                is a file.
            pattern: Matched against each candidate's **file name** — never a
                directory component, never the full path — at whatever depth
                traversal reached. Supports ``*`` and ``?`` only; see
                :func:`_match_name`. The caller resolves the value (e.g. from
                ``bindings.pattern``); the loader merely matches it. Ignored
                when ``path`` is a file, exactly like ``recursive``.

        Raises:
            BindingLoadError: if ``pattern`` is empty or contains a path
                separator (checked before any filesystem access), the path is
                missing, YAML is malformed, or any entry fails validation.

        Note:
            Directory loads are all-or-nothing: the first malformed file
            aborts the load and any previously parsed files are discarded.
            Callers that need best-effort aggregation should iterate the
            files themselves and invoke ``load`` per file.

            ``pattern`` narrows *which* files are read; it changes nothing
            about how they are read. Ordering, the all-or-nothing contract
            and the safety caps all apply to the matched set unchanged.
            Matched files are sorted by the path string's code points,
            case-sensitively, on every platform.
        """
        # No pattern validation: every string is a valid pattern and the
        # loader never raises on one for syntactic reasons, matching apcore's
        # Algorithm A25 requirement 2 (PROTOCOL_SPEC §9.2.3) and §5.12.6
        # clause 6. `/` and `\\` are literals, so a pattern carrying one
        # simply matches no filename. See docs/features/binding-loader.md.
        try:
            import yaml
        except ImportError as exc:  # pragma: no cover
            raise BindingLoadError("PyYAML is required to load binding files") from exc

        p = Path(path)
        files: list[Path]
        if p.is_file():
            files = [p]
        elif p.is_dir():
            try:
                files = _select_files(p, recursive=recursive, pattern=pattern)
            except OSError as exc:
                # Per-entry errors during a recursive walk are best-effort
                # (os.walk swallows them); an error listing the *root* itself
                # surfaces as BindingLoadError rather than a bare OSError.
                raise BindingLoadError(f"failed to list directory: {exc}", file_path=str(p)) from exc
            if len(files) > _MAX_BINDING_FILES_PER_DIR:
                raise BindingLoadError(
                    f"too many files in directory: {len(files)} exceeds limit of {_MAX_BINDING_FILES_PER_DIR}",
                    file_path=str(p),
                )
        else:
            raise BindingLoadError(f"path does not exist: {p}", file_path=str(p))

        modules: list[ScannedModule] = []
        for f in files:
            if f.stat().st_size > _MAX_BINDING_FILE_SIZE:
                raise BindingLoadError(
                    f"file too large: {f.stat().st_size} bytes exceeds limit of {_MAX_BINDING_FILE_SIZE} bytes",
                    file_path=str(f),
                )
            try:
                raw = yaml.safe_load(f.read_text(encoding="utf-8"))
            except (OSError, UnicodeDecodeError, yaml.YAMLError) as exc:
                raise BindingLoadError(f"failed to parse YAML: {exc}", file_path=str(f)) from exc
            if raw is None:
                logger.warning("BindingLoader: %s is empty, skipping", f)
                continue
            modules.extend(self._parse_document(raw, file_path=str(f), strict=strict))
        return modules

    def load_data(self, data: dict[str, Any], *, strict: bool = False) -> list[ScannedModule]:
        """Parse a pre-loaded binding dict (``{"bindings": [...]}``)."""
        return self._parse_document(data, file_path=None, strict=strict)

    # ------------------------------------------------------------------
    # Trusted direct callable registration entry points
    # ------------------------------------------------------------------

    def resolve_target(self, target_string: str) -> Callable[..., Any]:
        """Resolve ``'module.path:callable'`` to an executable Python callable."""
        if ":" not in target_string:
            raise BindingInvalidTargetError(target=target_string)

        module_path, callable_name = target_string.split(":", 1)
        if self.trusted_package_prefixes is not None and not any(
            module_path == prefix.rstrip(".")
            or module_path.startswith(prefix if prefix.endswith(".") else prefix + ".")
            for prefix in self.trusted_package_prefixes
        ):
            raise BindingInvalidTargetError(target=target_string)

        try:
            mod = importlib.import_module(module_path)
        except ImportError as exc:
            raise BindingModuleNotFoundError(module_path=module_path) from exc

        if "." in callable_name:
            class_name, method_name = callable_name.split(".", 1)
            try:
                cls = getattr(mod, class_name)
            except AttributeError as exc:
                raise BindingCallableNotFoundError(callable_name=class_name, module_path=module_path) from exc
            try:
                instance = cls()
            except TypeError as exc:
                raise BindingCallableNotFoundError(callable_name=callable_name, module_path=module_path) from exc
            try:
                result = getattr(instance, method_name)
            except AttributeError as exc:
                raise BindingCallableNotFoundError(callable_name=callable_name, module_path=module_path) from exc
        else:
            try:
                result = getattr(mod, callable_name)
            except AttributeError as exc:
                raise BindingCallableNotFoundError(callable_name=callable_name, module_path=module_path) from exc

        if not callable(result):
            raise BindingNotCallableError(target=target_string)
        return result

    def load_and_register(
        self,
        file_path: str | Path,
        registry: Registry,
        config: Config | None = None,
    ) -> list[FunctionModule]:
        """Load a trusted ``.binding.yaml`` file, resolve callables, and register into *registry*."""
        file_str = str(file_path)
        path = Path(file_path)
        try:
            resolved_binding = path.resolve()
            content = resolved_binding.read_text(encoding="utf-8")
        except (OSError, RuntimeError, UnicodeError, ValueError) as exc:
            raise BindingFileInvalidError(file_path=file_str, reason=str(exc)) from exc

        binding_file_dir = resolved_binding.parent
        schema_loader = SchemaLoader(config=config, schemas_dir=binding_file_dir)

        import yaml

        try:
            data = yaml.safe_load(content)
        except yaml.YAMLError as exc:
            raise BindingFileInvalidError(file_path=file_str, reason=f"YAML parse error: {exc}") from exc

        if data is None:
            raise BindingFileInvalidError(file_path=file_str, reason="File is empty")
        if not isinstance(data, dict):
            raise BindingFileInvalidError(file_path=file_str, reason="Top-level must be a mapping")

        unknown = set(data) - _DOCUMENT_KEYS
        if unknown:
            raise BindingFileInvalidError(file_path=file_str, reason=f"Unknown top-level keys: {sorted(unknown)}")

        self._check_spec_version(data.get("spec_version"), file_path=file_str)

        if "bindings" not in data:
            raise BindingFileInvalidError(file_path=file_str, reason="Missing 'bindings' key")
        bindings = data["bindings"]
        if not isinstance(bindings, list):
            raise BindingFileInvalidError(file_path=file_str, reason="'bindings' must be a list")

        modules: list[FunctionModule] = []
        for entry in bindings:
            if not isinstance(entry, dict):
                raise BindingFileInvalidError(file_path=file_str, reason="Each binding entry must be a mapping")
            unknown_entry = set(entry) - _DIRECT_BINDING_ENTRY_KEYS
            if unknown_entry:
                raise BindingFileInvalidError(
                    file_path=file_str,
                    reason=f"Unknown binding entry keys: {sorted(unknown_entry)}",
                )
            if "module_id" not in entry:
                raise BindingFileInvalidError(file_path=file_str, reason="Binding entry missing 'module_id'")
            if "target" not in entry:
                raise BindingFileInvalidError(file_path=file_str, reason="Binding entry missing 'target'")
            _validate_binding_limits(entry, config, file_path=file_str)
            modules.append(
                self._create_module_from_binding(
                    entry,
                    binding_file_dir,
                    schema_loader,
                    config,
                    file_path=file_str,
                )
            )

        for module in modules:
            require_exact_runtime(module)
        for module in modules:
            registry.register(module.module_id, module)
        return modules

    def register_bindings(
        self,
        file_path: str | Path,
        registry: Registry,
        config: Config | None = None,
    ) -> list[FunctionModule]:
        """Alias for :meth:`load_and_register`."""
        return self.load_and_register(file_path, registry, config=config)

    def load_bindings(
        self,
        file_path: str | Path,
        registry: Registry,
        config: Config | None = None,
    ) -> list[FunctionModule]:
        """Compatibility alias for :meth:`load_and_register`."""
        return self.load_and_register(file_path, registry, config=config)

    def load_binding_dir(
        self,
        dir_path: str | Path | None = None,
        registry: Registry | None = None,
        pattern: str | None = None,
        *,
        config: Config | None = None,
    ) -> list[FunctionModule]:
        """Load and register all matching binding files in a directory."""
        if registry is None:
            raise TypeError("load_binding_dir() missing required argument: 'registry'")

        resolved_dir: Any = dir_path
        if resolved_dir is None:
            default_dir = config.get_default("bindings.dir") if config is not None else "./bindings"
            if config is None:
                resolved_dir = default_dir or "./bindings"
            else:
                cfg_dir = config.get("bindings.dir")
                resolved_dir = config.resolve_path(str(default_dir if cfg_dir in (None, "") else cfg_dir))

        resolved_pattern: Any = pattern
        if resolved_pattern is None and config is not None:
            resolved_pattern = config.get("bindings.pattern")
        if resolved_pattern is None:
            resolved_pattern = _DEFAULT_BINDING_PATTERN

        resolved_dir_str = str(resolved_dir)
        resolved_pattern_str = str(resolved_pattern)
        p = Path(resolved_dir_str)
        if not p.is_dir():
            raise BindingFileInvalidError(
                file_path=resolved_dir_str,
                reason="Resolved binding directory does not exist",
            )

        results: list[FunctionModule] = []
        candidates = sorted(
            (entry for entry in p.iterdir() if entry.is_file() and _match_name(resolved_pattern_str, entry.name)),
            key=str,
        )
        for f in candidates:
            results.extend(self.load_and_register(f, registry, config=config))
        return results

    def _resolve_direct_schema(
        self,
        binding: dict[str, Any],
        binding_file_dir: Path,
        schema_loader: SchemaLoader,
        config: Config | None,
        *,
        file_path: str,
        module_id: str,
    ) -> tuple[type[BaseModel] | None, type[BaseModel] | None, bool]:
        modes = _detect_schema_modes(binding)
        if len(modes) > 1:
            raise BindingSchemaModeConflictError(
                module_id=module_id,
                modes_listed=modes,
                file_path=file_path,
            )

        if "input_schema" in binding or "output_schema" in binding:
            if "input_schema" not in binding or "output_schema" not in binding:
                raise BindingFileInvalidError(
                    file_path=file_path,
                    reason=(
                        f"binding '{module_id}': explicit schema mode requires both 'input_schema' and 'output_schema'"
                    ),
                )
            return (*_binding_models(schema_loader, binding, file_path), False)

        if "schema_ref" in binding:
            import yaml

            ref_path = _schema_ref_path(binding["schema_ref"], binding_file_dir, config, file_path)
            try:
                ref_data = yaml.safe_load(ref_path.read_text(encoding="utf-8"))
            except (OSError, UnicodeError):
                raise BindingFileInvalidError(
                    file_path=str(ref_path),
                    reason="Unable to read schema reference as UTF-8",
                ) from None
            except yaml.YAMLError:
                raise BindingFileInvalidError(
                    file_path=str(ref_path),
                    reason="Schema reference contains invalid YAML",
                ) from None
            if not isinstance(ref_data, dict) or any(
                not isinstance(ref_data.get(field, {}), dict) for field in ("input_schema", "output_schema")
            ):
                raise BindingFileInvalidError(
                    file_path=str(ref_path),
                    reason="Schema reference and its input/output schemas must be mappings",
                )
            return (*_binding_models(schema_loader, ref_data, str(ref_path)), False)

        try:
            auto_mode = _normalize_auto_schema(binding.get("auto_schema"))
        except ValueError as exc:
            raise BindingFileInvalidError(file_path=file_path, reason=f"binding '{module_id}': {exc}") from exc
        if "auto_schema" in binding and auto_mode is None:
            raise BindingSchemaInferenceFailedError(
                target=binding["target"],
                module_id=module_id,
                file_path=file_path,
                remediation="auto_schema is explicitly false; provide input_schema/output_schema or schema_ref instead",
            )
        return None, None, auto_mode == "strict"

    def _create_module_from_binding(
        self,
        binding: dict[str, Any],
        binding_file_dir: Path,
        schema_loader: SchemaLoader,
        config: Config | None,
        *,
        file_path: str,
    ) -> FunctionModule:
        module_id = str(binding["module_id"])
        display = binding.get("display")
        metadata = binding.get("metadata")
        if display is not None:
            if not isinstance(display, dict):
                raise BindingFileInvalidError(file_path=file_path, reason="'display' must be a mapping")
            if metadata is not None and not isinstance(metadata, dict):
                raise BindingFileInvalidError(file_path=file_path, reason="'metadata' must be a mapping")
            metadata = {**_safe_metadata(metadata or {}), "display": copy.deepcopy(display)}
        elif metadata is not None:
            if not isinstance(metadata, dict):
                raise BindingFileInvalidError(file_path=file_path, reason="'metadata' must be a mapping")
            metadata = _safe_metadata(metadata)

        func = self.resolve_target(str(binding["target"]))
        input_schema, output_schema, strict = self._resolve_direct_schema(
            binding,
            binding_file_dir,
            schema_loader,
            config,
            file_path=file_path,
            module_id=module_id,
        )

        try:
            module = FunctionModule(
                func=func,
                module_id=module_id,
                description=binding.get("description"),
                documentation=binding.get("documentation"),
                tags=binding.get("tags"),
                version=binding.get("version", "1.0.0"),
                annotations=binding.get("annotations"),
                metadata=metadata,
                display=display,
                input_schema=input_schema,
                output_schema=output_schema,
                resources=binding.get("resources"),
            )
        except (FuncMissingTypeHintError, FuncMissingReturnTypeError) as exc:
            raise BindingSchemaInferenceFailedError(
                target=str(binding["target"]),
                module_id=module_id,
                file_path=file_path,
            ) from exc

        if strict:
            assert_openai_strict_compatible(
                module.input_schema.model_json_schema(),
                module_id=module_id,
                side="input",
                file_path=file_path,
            )
            assert_openai_strict_compatible(
                module.output_schema.model_json_schema(),
                module_id=module_id,
                side="output",
                file_path=file_path,
            )
        return module

    # ------------------------------------------------------------------
    # Internal helpers
    # ------------------------------------------------------------------

    def _parse_document(
        self,
        data: Any,
        *,
        file_path: str | None,
        strict: bool,
    ) -> list[ScannedModule]:
        if not isinstance(data, dict):
            raise BindingLoadError(
                "top-level binding document must be a mapping",
                file_path=file_path,
            )

        unknown_document_keys = data.keys() - _DOCUMENT_KEYS
        if unknown_document_keys:
            raise BindingLoadError(
                f"unknown top-level binding document keys: {self._format_keys(unknown_document_keys)}",
                file_path=file_path,
            )

        self._check_spec_version(data.get("spec_version"), file_path=file_path)

        bindings = data.get("bindings")
        if not isinstance(bindings, list):
            raise BindingLoadError(
                "'bindings' key missing or not a list",
                file_path=file_path,
            )

        modules: list[ScannedModule] = []
        for entry in bindings:
            if not isinstance(entry, dict):
                raise BindingLoadError(
                    "binding entry must be a mapping",
                    file_path=file_path,
                )
            modules.append(self._parse_entry(entry, file_path=file_path, strict=strict))
        return modules

    @staticmethod
    def _check_spec_version(spec_version: Any, *, file_path: str | None) -> None:
        if spec_version is None:
            logger.warning(
                "BindingLoader: %s missing 'spec_version'; defaulting to '1.0'.",
                file_path or "<inline>",
            )
            return
        if not isinstance(spec_version, str) or spec_version not in _SUPPORTED_SPEC_VERSIONS:
            logger.warning(
                "BindingLoader: %s has spec_version=%r newer than supported %s; proceeding best-effort.",
                file_path or "<inline>",
                spec_version,
                sorted(_SUPPORTED_SPEC_VERSIONS),
            )

    def _parse_entry(
        self,
        entry: dict[str, Any],
        *,
        file_path: str | None,
        strict: bool,
    ) -> ScannedModule:
        unknown_entry_keys = entry.keys() - _BINDING_ENTRY_KEYS
        if unknown_entry_keys:
            raise BindingLoadError(
                f"unknown binding entry keys: {self._format_keys(unknown_entry_keys)}",
                file_path=file_path,
                module_id=entry.get("module_id") if isinstance(entry.get("module_id"), str) else None,
            )

        has_input_schema = "input_schema" in entry
        has_output_schema = "output_schema" in entry
        if has_input_schema != has_output_schema:
            raise BindingLoadError(
                "'input_schema' and 'output_schema' must be supplied together",
                file_path=file_path,
                module_id=entry.get("module_id") if isinstance(entry.get("module_id"), str) else None,
            )

        required = _STRICT_REQUIRED if strict else _LOOSE_REQUIRED
        # A required field is "missing or invalid" when absent, null, or of
        # the wrong type. Previously only absent/None was rejected, so
        # ``module_id: 42`` or ``target: true`` silently coerced to
        # ``str(42)="42"`` downstream and corrupted the registered module.
        # This now matches the Rust loader's strict behaviour.
        missing = [f for f in required if self._required_field_invalid(f, entry)]
        if missing:
            raise BindingLoadError(
                "missing or invalid required fields",
                file_path=file_path,
                module_id=entry.get("module_id") if isinstance(entry.get("module_id"), str) else None,
                missing_fields=missing,
            )

        # Loose-mode wrong-type policy (apcore-toolkit/docs/features/binding-loader.md
        # § Loose-mode wrong-type policy): for non-required fields
        # (input_schema / output_schema / tags), strict mode raises
        # BindingLoadError, loose mode warns and coerces to the empty default —
        # mirroring the Rust and TypeScript loaders.
        raw_input_schema = entry.get("input_schema")
        if raw_input_schema is not None and not isinstance(raw_input_schema, dict):
            if strict:
                raise BindingLoadError(
                    f"'input_schema' must be a mapping, got {type(raw_input_schema).__name__!r}",
                    file_path=file_path,
                    module_id=entry.get("module_id"),
                )
            logger.warning(
                "binding entry %r: 'input_schema' must be a mapping, got %r — coercing to {}",
                entry.get("module_id"),
                type(raw_input_schema).__name__,
            )
            raw_input_schema = None
        raw_output_schema = entry.get("output_schema")
        if raw_output_schema is not None and not isinstance(raw_output_schema, dict):
            if strict:
                raise BindingLoadError(
                    f"'output_schema' must be a mapping, got {type(raw_output_schema).__name__!r}",
                    file_path=file_path,
                    module_id=entry.get("module_id"),
                )
            logger.warning(
                "binding entry %r: 'output_schema' must be a mapping, got %r — coercing to {}",
                entry.get("module_id"),
                type(raw_output_schema).__name__,
            )
            raw_output_schema = None
        raw_tags = entry.get("tags")
        if raw_tags is not None and not isinstance(raw_tags, list):
            if strict:
                raise BindingLoadError(
                    f"'tags' must be a list, got {type(raw_tags).__name__!r}",
                    file_path=file_path,
                    module_id=entry.get("module_id"),
                )
            logger.warning(
                "binding entry %r: 'tags' must be a list, got %r — coercing to []",
                entry.get("module_id"),
                type(raw_tags).__name__,
            )
            raw_tags = None

        # Deep-copy nested containers so later caller mutation of a
        # ScannedModule.input_schema/output_schema/metadata does not leak back
        # into the parsed YAML source graph. Matches the Rust loader
        # (serde_json::Value.clone is deep) and brings Python in line with the
        # defensive-copy contract already applied to display/examples.
        return ScannedModule(
            module_id=str(entry["module_id"]),
            description=entry.get("description") or "",
            input_schema=copy.deepcopy(raw_input_schema) if raw_input_schema else {},
            output_schema=copy.deepcopy(raw_output_schema) if raw_output_schema else {},
            tags=list(raw_tags) if raw_tags else [],
            target=str(entry["target"]),
            version=str(entry.get("version") or "1.0.0"),
            annotations=self._parse_annotations(entry.get("annotations"), module_id=entry["module_id"]),
            documentation=entry.get("documentation"),
            suggested_alias=entry.get("suggested_alias"),
            examples=self._parse_examples(entry.get("examples"), module_id=entry["module_id"]),
            metadata=_safe_metadata(entry.get("metadata") or {}),
            display=self._parse_display(entry.get("display"), module_id=entry["module_id"]),
            warnings=list(entry.get("warnings") or []),
        )

    @staticmethod
    def _format_keys(keys: set[Any]) -> str:
        """Render arbitrary YAML mapping keys deterministically for errors."""
        return ", ".join(sorted(repr(key) for key in keys))

    @staticmethod
    def _required_field_invalid(field: str, entry: dict[str, Any]) -> bool:
        """Return True if ``entry[field]`` is absent, null, or the wrong type.

        Schema fields (``input_schema``, ``output_schema``) must be mappings.
        All other required fields (``module_id``, ``target``) must be
        non-empty strings. This rejects YAML like ``module_id: 42`` or
        ``target: true`` that previously slipped through and got coerced
        to ``"42"`` / ``"True"`` downstream.
        """
        if field not in entry:
            return True
        value = entry[field]
        if value is None:
            return True
        if field in ("input_schema", "output_schema"):
            return not isinstance(value, dict)
        # module_id, target — must be non-empty string
        return not isinstance(value, str) or len(value) == 0

    @staticmethod
    def _parse_display(data: Any, *, module_id: str) -> dict[str, Any] | None:
        """Parse the optional display overlay field.

        Behaviour mirrors ``_parse_annotations``/``_parse_examples``: silently
        accepts absent or explicit-``None`` values, and emits a WARNING when
        the field is present but has the wrong shape. Returning ``None`` when
        a malformed overlay is dropped ensures callers do not silently persist
        corrupt data on round-trip.
        """
        if data is None:
            return None
        if not isinstance(data, dict):
            logger.warning(
                "BindingLoader: display for module %s is not a dict (%r); ignoring",
                module_id,
                type(data).__name__,
            )
            return None
        return copy.deepcopy(data)

    @staticmethod
    def _parse_annotations(data: Any, *, module_id: str) -> ModuleAnnotations | None:
        if data is None:
            return None
        if not isinstance(data, dict):
            logger.warning(
                "BindingLoader: annotations for module %s is not a dict (%r); treating as None",
                module_id,
                type(data).__name__,
            )
            return None
        try:
            return ModuleAnnotations.from_dict(data)
        except (TypeError, ValueError) as exc:
            logger.warning(
                "BindingLoader: failed to parse annotations for module %s: %s; treating as None",
                module_id,
                exc,
            )
            return None

    @staticmethod
    def _parse_examples(data: Any, *, module_id: str) -> list[ModuleExample]:
        if data is None:
            return []
        if not isinstance(data, list):
            logger.warning(
                "BindingLoader: examples for module %s is not a list; ignoring",
                module_id,
            )
            return []
        result: list[ModuleExample] = []
        for i, ex in enumerate(data):
            if not isinstance(ex, dict):
                logger.warning(
                    "BindingLoader: examples[%d] of module %s is not a dict; ignoring",
                    i,
                    module_id,
                )
                continue
            try:
                result.append(ModuleExample(**ex))
            except TypeError as exc:
                logger.warning(
                    "BindingLoader: examples[%d] of module %s malformed: %s; ignoring",
                    i,
                    module_id,
                    exc,
                )
        return result
