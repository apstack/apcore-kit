"""Filesystem schema loading and path-confined ``$ref`` resolution for ``apcore_kit.toolkit``.

Responsibility split (0.35 Core / 0.3 Kit):
- ``FileRefResolver`` owns filesystem I/O, ``apcore://`` canonical URI mapping,
  and strict path confinement inside ``schemas_dir``.
- Loaded document maps are handed to Core's pure in-memory
  :class:`apcore.schema.ref_resolver.InMemoryRefResolver`, so Core remains the
  single authority for ``SCHEMA_CIRCULAR_REF`` and ``SCHEMA_MAX_DEPTH_EXCEEDED``.
"""

from __future__ import annotations

import copy
import logging
import re
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar, cast

from jsonschema import Draft202012Validator
from jsonschema.exceptions import SchemaError as JsonSchemaError
from pydantic import BaseModel, ConfigDict, create_model, model_validator
from pydantic_core import PydanticCustomError

from apcore.errors import SchemaNotFoundError, SchemaParseError
from apcore.schema.hardening import content_hash
from apcore.schema.ref_resolver import InMemoryRefResolver
from apcore.schema.types import ResolvedSchema, SchemaDefinition

if TYPE_CHECKING:
    from apcore_kit.config import Config

__all__ = [
    "FileRefResolver",
    "SchemaLoader",
    "load_metadata_file",
]

logger = logging.getLogger(__name__)

_MODULE_ID_RE = re.compile(r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$")



#: Document-version floors pinned by the Core protocol spec. Kept local rather
#: than importing Core's private constants; the Toolkit loader only needs to
#: choose the right compatibility line before calling public ``negotiate_version``.
_LEGACY_DOCUMENT_VERSION = "1.66.0"
_CURRENT_DOCUMENT_VERSION = "2.1.0"


def _negotiate_document_version(declared: str) -> None:
    """Reject an incompatible schema document version at load time."""
    import re

    from apcore.version import VersionIncompatibleError, negotiate_version

    normalized = declared.strip()
    if re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", normalized):
        normalized += ".0"
    supported = _LEGACY_DOCUMENT_VERSION if normalized.startswith("1.") else _CURRENT_DOCUMENT_VERSION
    try:
        negotiate_version(normalized, supported)
    except ValueError as exc:
        raise VersionIncompatibleError(declared, supported, "Invalid semantic version") from exc

class _SourceSchemaModel(BaseModel):
    """A Pydantic model that validates against and exposes its exact source JSON Schema."""

    __apcore_source_schema__: ClassVar[dict[str, Any]]
    model_config = ConfigDict(extra="allow")

    @classmethod
    def model_json_schema(cls, *args: Any, **kwargs: Any) -> dict[str, Any]:
        return copy.deepcopy(cls.__apcore_source_schema__)


def _generate_source_model(schema: dict[str, Any], model_name: str) -> type[BaseModel]:
    """Build a Pydantic model enforcing *schema* via Draft 2020-12 JSON Schema validation."""
    try:
        Draft202012Validator.check_schema(schema)
    except JsonSchemaError as exc:
        raise SchemaParseError(message=f"Invalid JSON Schema for '{model_name}': {exc.message}") from exc

    validator = Draft202012Validator(schema)

    def _validate_before(cls: type[Any], data: Any) -> Any:
        err = next(validator.iter_errors(data), None)
        if err is not None:
            keyword = str(err.validator or "value")
            raise PydanticCustomError(
                cast(Any, keyword),
                "{message}",
                {"expected": err.validator_value, "message": err.message},
            )
        return data

    required = set(schema.get("required", ()))
    fields: dict[str, Any] = {
        name: (Any, ... if name in required else None)
        for name in schema.get("properties", {})
        if isinstance(name, str) and not name.startswith("_") and not hasattr(_SourceSchemaModel, name)
    }
    model = create_model(  # type: ignore[call-overload]
        model_name,
        __base__=_SourceSchemaModel,
        __validators__={"_apcore_source_contract": model_validator(mode="before")(_validate_before)},
        **fields,
    )
    model.__apcore_source_schema__ = copy.deepcopy(schema)  # type: ignore[attr-defined]
    model.__apcore_has_assertions__ = True  # type: ignore[attr-defined]
    return model


def load_metadata_file(path: str | Path) -> dict[str, Any]:
    """Load a companion ``*_meta.yaml`` file and return its mapping."""
    import yaml

    meta_path = Path(path)
    if not meta_path.is_file():
        raise SchemaNotFoundError(schema_id=str(meta_path))
    try:
        parsed = yaml.safe_load(meta_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, yaml.YAMLError) as exc:
        raise SchemaParseError(message=f"Invalid metadata YAML in {meta_path}: {exc}") from exc
    if parsed is None:
        return {}
    if not isinstance(parsed, dict):
        raise SchemaParseError(message=f"Metadata file {meta_path} must be a YAML mapping")
    return parsed


class FileRefResolver:
    """Filesystem ``$ref`` loader with strict path confinement backed by Core's ``InMemoryRefResolver``.

    All referenced files are confined to ``schemas_dir`` and loaded into an
    in-memory document map, which is then resolved by Core's
    :class:`apcore.schema.ref_resolver.InMemoryRefResolver` so Core enforces
    ``SCHEMA_CIRCULAR_REF`` and ``SCHEMA_MAX_DEPTH_EXCEEDED``.
    """

    def __init__(self, schemas_dir: str | Path, max_depth: int = 32) -> None:
        self._schemas_dir = Path(schemas_dir).resolve()
        self._max_depth = max_depth
        self._file_cache: dict[Path, dict[str, Any]] = {}

    @property
    def schemas_dir(self) -> Path:
        return self._schemas_dir

    def clear_cache(self) -> None:
        """Clear cached parsed schema files."""
        self._file_cache.clear()

    def resolve(self, schema: dict[str, Any], current_file: Path | None = None) -> dict[str, Any]:
        """Load confined filesystem ``$ref`` targets and resolve via Core's ``InMemoryRefResolver``."""
        documents: dict[str, dict[str, Any]] = {}
        loaded_keys: set[str] = set()

        origin_file = current_file.resolve() if current_file is not None else None
        origin_doc: dict[str, Any] | None = None
        origin_key: str | None = None
        if origin_file is not None:
            self._assert_within_schemas_dir(origin_file, str(origin_file))
            origin_doc = self._load_file(origin_file)
            origin_key = self._doc_key(origin_file)
            loaded_keys.add(origin_key)
            documents[origin_key] = self._prepare_document(
                origin_doc,
                file_path=origin_file,
                documents=documents,
                loaded_keys=loaded_keys,
            )

        prepared_root = self._prepare_root_schema(
            copy.deepcopy(schema),
            origin_file=origin_file,
            origin_doc=origin_doc,
            origin_key=origin_key,
            documents=documents,
            loaded_keys=loaded_keys,
        )

        resolver = InMemoryRefResolver(documents=documents, max_depth=self._max_depth)
        resolved = resolver.resolve(prepared_root)
        if not isinstance(resolved, dict):
            return copy.deepcopy(schema)
        return resolved

    def module_file(self, module_id: str) -> Path:
        """Resolve a canonical module's ``.schema.yaml`` file inside ``schemas_dir``."""
        if not isinstance(module_id, str) or not _MODULE_ID_RE.match(module_id):
            raise SchemaNotFoundError(schema_id=module_id)
        try:
            path = (self._schemas_dir / (module_id.replace(".", "/") + ".schema.yaml")).resolve()
        except (OSError, RuntimeError):
            raise SchemaNotFoundError(schema_id=module_id) from None
        self._assert_within_schemas_dir(path, module_id)
        return path

    def _doc_key(self, resolved_path: Path) -> str:
        rel = resolved_path.relative_to(self._schemas_dir)
        return rel.as_posix()

    def _assert_within_schemas_dir(self, resolved_path: Path, ref_string: str) -> None:
        if resolved_path == self._schemas_dir:
            return
        if not resolved_path.is_relative_to(self._schemas_dir):
            raise SchemaNotFoundError(schema_id=f"Reference '{ref_string}' resolves outside schemas directory")

    def _parse_external_ref(self, ref_string: str, current_file: Path | None) -> tuple[Path, str]:
        if ref_string.startswith("apcore://"):
            remainder = ref_string[len("apcore://") :]
            parts = remainder.split("/")
            canonical_id = parts[0]
            pointer_parts = parts[1:]
            pointer = "/" + "/".join(pointer_parts) if pointer_parts else ""
            return self.module_file(canonical_id), pointer

        if "#" in ref_string:
            file_part, pointer = ref_string.split("#", 1)
        else:
            file_part, pointer = ref_string, ""

        base = current_file.parent if current_file is not None else self._schemas_dir
        try:
            resolved = (base / file_part).resolve()
        except (OSError, RuntimeError):
            raise SchemaNotFoundError(schema_id=ref_string) from None
        self._assert_within_schemas_dir(resolved, ref_string)
        return resolved, pointer

    def _load_file(self, file_path: Path) -> dict[str, Any]:
        resolved = file_path.resolve()
        if resolved in self._file_cache:
            return self._file_cache[resolved]
        if not resolved.exists() or not resolved.is_file():
            raise SchemaNotFoundError(schema_id=str(resolved))

        content = resolved.read_text(encoding="utf-8")
        if not content.strip():
            self._file_cache[resolved] = {}
            return {}

        import yaml

        try:
            parsed = yaml.safe_load(content)
        except yaml.YAMLError as exc:
            raise SchemaParseError(message=f"Invalid YAML in {resolved}: {exc}") from exc

        if parsed is None:
            self._file_cache[resolved] = {}
            return {}
        if not isinstance(parsed, dict):
            raise SchemaParseError(
                message=f"Schema file {resolved} must be a YAML mapping, got {type(parsed).__name__}"
            )

        self._file_cache[resolved] = parsed
        return parsed

    @staticmethod
    def _pointer_exists(document: dict[str, Any], pointer: str) -> bool:
        if not pointer:
            return True
        segments = pointer.split("/")
        if segments and segments[0] == "":
            segments = segments[1:]
        current: Any = document
        for segment in segments:
            seg = segment.replace("~1", "/").replace("~0", "~")
            if isinstance(current, dict) and seg in current:
                current = current[seg]
            else:
                return False
        return True

    def _ensure_loaded(
        self,
        target_path: Path,
        documents: dict[str, dict[str, Any]],
        loaded_keys: set[str],
    ) -> str:
        key = self._doc_key(target_path)
        if key not in loaded_keys:
            loaded_keys.add(key)
            raw_doc = self._load_file(target_path)
            documents[key] = self._prepare_document(
                raw_doc,
                file_path=target_path,
                documents=documents,
                loaded_keys=loaded_keys,
            )
        return key

    def _prepare_document(
        self,
        doc: dict[str, Any],
        *,
        file_path: Path,
        documents: dict[str, dict[str, Any]],
        loaded_keys: set[str],
    ) -> dict[str, Any]:
        cloned = copy.deepcopy(doc)
        self._rewrite_refs(cloned, current_file=file_path, documents=documents, loaded_keys=loaded_keys)
        return cloned

    def _prepare_root_schema(
        self,
        root: dict[str, Any],
        *,
        origin_file: Path | None,
        origin_doc: dict[str, Any] | None,
        origin_key: str | None,
        documents: dict[str, dict[str, Any]],
        loaded_keys: set[str],
    ) -> dict[str, Any]:
        def _walk(node: Any) -> None:
            if isinstance(node, dict):
                ref = node.get("$ref")
                if isinstance(ref, str):
                    if ref.startswith("#"):
                        pointer = ref[1:]
                        # Prefer file-root pointer when present and not in root node (D-104)
                        if (
                            pointer
                            and origin_doc is not None
                            and origin_key is not None
                            and self._pointer_exists(origin_doc, pointer)
                            and not self._pointer_exists(root, pointer)
                        ):
                            node["$ref"] = f"{origin_key}#{pointer}"
                    else:
                        target_path, pointer = self._parse_external_ref(ref, origin_file)
                        key = self._ensure_loaded(target_path, documents, loaded_keys)
                        node["$ref"] = f"{key}#{pointer}" if pointer else key
                for key, val in node.items():
                    if key != "$ref":
                        _walk(val)
            elif isinstance(node, list):
                for item in node:
                    _walk(item)

        _walk(root)
        return root

    def _rewrite_refs(
        self,
        node: Any,
        *,
        current_file: Path,
        documents: dict[str, dict[str, Any]],
        loaded_keys: set[str],
    ) -> None:
        if isinstance(node, dict):
            ref = node.get("$ref")
            if isinstance(ref, str) and not ref.startswith("#"):
                target_path, pointer = self._parse_external_ref(ref, current_file)
                key = self._ensure_loaded(target_path, documents, loaded_keys)
                node["$ref"] = f"{key}#{pointer}" if pointer else key
            for key, val in node.items():
                if key != "$ref":
                    self._rewrite_refs(val, current_file=current_file, documents=documents, loaded_keys=loaded_keys)
        elif isinstance(node, list):
            for item in node:
                self._rewrite_refs(item, current_file=current_file, documents=documents, loaded_keys=loaded_keys)


class SchemaLoader:
    """Filesystem ``*.schema.yaml`` loader, ``$ref`` resolver, and model generator."""

    def __init__(
        self,
        config: Config | None = None,
        schemas_dir: str | Path | None = None,
        *,
        max_depth: int | None = None,
    ) -> None:
        self._config = config
        if schemas_dir is not None:
            self._schemas_dir = Path(schemas_dir).resolve()
        elif config is not None:
            default_root = config.get_default("schema.root") or "./schemas"
            root = config.get("schema.root", default_root) or default_root
            self._schemas_dir = Path(config.resolve_path(str(root))).resolve()
        else:
            self._schemas_dir = Path("./schemas").resolve()

        resolved_depth = (
            max_depth
            if max_depth is not None
            else (int(config.get("schema.max_ref_depth", 32)) if config is not None else 32)
        )
        self._resolver = FileRefResolver(self._schemas_dir, max_depth=resolved_depth)
        self._schema_cache: dict[str, SchemaDefinition] = {}
        self._content_cache: dict[str, tuple[ResolvedSchema, ResolvedSchema]] = {}

    @property
    def schemas_dir(self) -> Path:
        return self._schemas_dir

    @property
    def resolver(self) -> FileRefResolver:
        return self._resolver

    def load(self, module_id: str) -> SchemaDefinition:
        """Load a ``<module_id>.schema.yaml`` definition from ``schemas_dir``."""
        if module_id in self._schema_cache:
            return self._schema_cache[module_id]

        file_path = self._resolver.module_file(module_id)
        if not file_path.exists():
            raise SchemaNotFoundError(schema_id=module_id)

        import yaml

        try:
            data = yaml.safe_load(file_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, yaml.YAMLError) as exc:
            raise SchemaParseError(message=f"Invalid YAML in schema for '{module_id}': {exc}") from exc

        if data is None or not isinstance(data, dict):
            raise SchemaParseError(message=f"Schema file for '{module_id}' is empty or not a mapping")

        for field_name in ("input_schema", "output_schema", "description"):
            if field_name not in data:
                raise SchemaParseError(message=f"Missing required field: {field_name} in schema for '{module_id}'")

        if "version" in data:
            _negotiate_document_version(str(data["version"]))

        definitions = dict(data.get("definitions", {}))
        definitions.update(data.get("$defs", {}))

        sd = SchemaDefinition(
            module_id=data.get("module_id", module_id),
            description=data["description"],
            input_schema=data["input_schema"],
            output_schema=data["output_schema"],
            error_schema=data.get("error_schema"),
            definitions=definitions,
            version=str(data.get("version", "1.0.0")),
            documentation=data.get("documentation"),
            schema_url=data.get("$schema"),
            source_path=file_path,
        )
        self._schema_cache[module_id] = sd
        return sd

    def resolve(self, schema_def: SchemaDefinition) -> tuple[ResolvedSchema, ResolvedSchema]:
        """Resolve all ``$ref`` pointers in *schema_def* and compile input/output models."""
        resolved_input = self._resolver.resolve(schema_def.input_schema, schema_def.source_path)
        resolved_output = self._resolver.resolve(schema_def.output_schema, schema_def.source_path)

        digest = content_hash({"input": resolved_input, "output": resolved_output})
        if digest in self._content_cache:
            cached_in, cached_out = self._content_cache[digest]
            return (
                ResolvedSchema(
                    json_schema=copy.deepcopy(cached_in.json_schema),
                    model=cached_in.model,
                    module_id=schema_def.module_id,
                    direction="input",
                ),
                ResolvedSchema(
                    json_schema=copy.deepcopy(cached_out.json_schema),
                    model=cached_out.model,
                    module_id=schema_def.module_id,
                    direction="output",
                ),
            )

        input_model = self.generate_model(resolved_input, f"{schema_def.module_id}_Input")
        output_model = self.generate_model(resolved_output, f"{schema_def.module_id}_Output")
        pair = (
            ResolvedSchema(
                json_schema=resolved_input,
                model=input_model,
                module_id=schema_def.module_id,
                direction="input",
            ),
            ResolvedSchema(
                json_schema=resolved_output,
                model=output_model,
                module_id=schema_def.module_id,
                direction="output",
            ),
        )
        self._content_cache[digest] = pair
        return pair

    def generate_model(
        self,
        json_schema: dict[str, Any],
        model_name: str,
        *,
        validate_source: bool = True,
    ) -> type[BaseModel]:
        """Generate a Pydantic ``BaseModel`` enforcing *json_schema*."""
        _ = validate_source
        return _generate_source_model(json_schema, model_name)

    def clear_cache(self) -> None:
        """Clear schema, content, and file caches."""
        self._schema_cache.clear()
        self._content_cache.clear()
        self._resolver.clear_cache()
