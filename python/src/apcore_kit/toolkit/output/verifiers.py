"""Built-in verifiers for output writers.

Each verifier implements the Verifier protocol and checks a specific
aspect of a written artifact.
"""

from __future__ import annotations

import ast
import json
import logging
import math
from copy import deepcopy
from typing import Any

from apcore_kit.toolkit.output.types import Verifier, VerifyResult

logger = logging.getLogger("apcore_kit.toolkit")


class YAMLVerifier:
    """Verify that a YAML binding file is parseable and contains required fields."""

    def verify(self, path: str, _module_id: str) -> VerifyResult:
        if not path:
            return VerifyResult(ok=True)
        import yaml  # type: ignore[import-untyped]

        try:
            with open(path, encoding="utf-8") as f:
                parsed = yaml.safe_load(f)
        except (OSError, UnicodeDecodeError) as exc:
            return VerifyResult(ok=False, error=f"Cannot read file: {exc}")
        except yaml.YAMLError as exc:
            return VerifyResult(ok=False, error=f"Invalid YAML: {exc}")

        if not isinstance(parsed, dict):
            return VerifyResult(ok=False, error="YAML root is not a mapping")

        bindings = parsed.get("bindings")
        if not isinstance(bindings, list) or len(bindings) == 0:
            return VerifyResult(ok=False, error="Missing or empty 'bindings' list")

        for i, entry in enumerate(bindings):
            if not isinstance(entry, dict):
                return VerifyResult(ok=False, error=f"Binding entry {i} is not a mapping")
            for field in ("module_id", "target"):
                val = entry.get(field)
                if not isinstance(val, str) or not val.strip():
                    return VerifyResult(
                        ok=False,
                        error=f"Entry {i}: missing required field '{field}' in binding",
                    )

        return VerifyResult(ok=True)


class SyntaxVerifier:
    """Verify that a Python source file has valid syntax."""

    def verify(self, path: str, _module_id: str) -> VerifyResult:
        if not path:
            return VerifyResult(ok=True)
        try:
            with open(path, encoding="utf-8") as f:
                source = f.read()
            ast.parse(source, filename=path)
        except (OSError, UnicodeDecodeError) as exc:
            return VerifyResult(ok=False, error=f"Cannot read file: {exc}")
        except SyntaxError as exc:
            return VerifyResult(ok=False, error=f"Invalid Python syntax: {exc}")
        return VerifyResult(ok=True)


class RegistryVerifier:
    """Verify that a module is registered and retrievable from a registry.

    Args:
        registry: The apcore Registry instance to check against.
    """

    def __init__(self, registry: Any) -> None:
        self._registry = registry

    def verify(self, _path: str, module_id: str) -> VerifyResult:
        try:
            retrieved = self._registry.get(module_id)
            if retrieved is None:
                return VerifyResult(
                    ok=False,
                    error=f"Module '{module_id}' not found in registry after registration",
                )
        except Exception as exc:
            return VerifyResult(ok=False, error=f"Registry lookup failed: {exc}")
        return VerifyResult(ok=True)


class MagicBytesVerifier:
    """Verify that a file starts with expected magic bytes.

    Args:
        expected: The byte sequence the file should start with.
    """

    def __init__(self, expected: bytes) -> None:
        self._expected = expected

    def verify(self, path: str, _module_id: str) -> VerifyResult:
        if not path:
            return VerifyResult(ok=True)
        try:
            with open(path, "rb") as f:
                header = f.read(len(self._expected))
        except OSError as exc:
            return VerifyResult(ok=False, error=f"Cannot read file: {exc}")

        if header != self._expected:
            return VerifyResult(
                ok=False,
                error=f"Magic bytes mismatch: expected {self._expected!r}, got {header!r}",
            )
        return VerifyResult(ok=True)


def _finite_json_float(token: str) -> float:
    value = float(token)
    if not math.isfinite(value):
        raise ValueError("Non-finite JSON number")
    return value


class JSONVerifier:
    """Verify that a file contains valid JSON, with optional schema validation.

    Args:
        schema: Optional JSON Schema dict to validate against. If not provided,
            only checks that the file is valid JSON.
    """

    def __init__(self, schema: dict[str, Any] | None = None) -> None:
        self._schema = deepcopy(schema)
        self._validator: Any = None

    def verify(self, path: str, _module_id: str) -> VerifyResult:
        if not path:
            return VerifyResult(ok=True)
        try:
            with open(path, encoding="utf-8") as f:
                data = json.load(f, parse_constant=_finite_json_float, parse_float=_finite_json_float)
        except (OSError, UnicodeDecodeError) as exc:
            return VerifyResult(ok=False, error=f"Cannot read file: {exc}")
        except (ValueError, RecursionError) as exc:
            return VerifyResult(ok=False, error=f"Invalid JSON: {exc}")

        if self._schema is not None:
            try:
                import jsonschema  # type: ignore[import-untyped]

                from apcore_kit._schema_validation import prepare_output_validator

                if self._validator is None:
                    snapshot = json.loads(json.dumps(self._schema, allow_nan=False))
                    self._validator = prepare_output_validator(snapshot)
                try:
                    self._validator.validate(data)
                except jsonschema.ValidationError as exc:
                    return VerifyResult(ok=False, error=f"JSON schema validation failed ({exc.validator})")
            except ImportError:
                return VerifyResult(
                    ok=False,
                    error=(
                        "jsonschema package required for schema validation but not installed. "
                        "Run pip install 'apcore-kit[json-schema]' and try again."
                    ),
                )
            except Exception:
                return VerifyResult(ok=False, error="Invalid or unsupported JSON schema")

        return VerifyResult(ok=True)


def run_verifier_chain(
    verifiers: list[Verifier],
    path: str,
    module_id: str,
) -> VerifyResult:
    """Run verifiers in order; stop on first failure.

    Args:
        verifiers: List of Verifier instances.
        path: File path (or empty string for registry-based verification).
        module_id: The module ID being verified.

    Returns:
        VerifyResult from the first failing verifier, or ok=True if all pass.
    """
    for verifier in verifiers:
        try:
            result = verifier.verify(path, module_id)
        except Exception as exc:
            name = type(verifier).__name__
            logger.debug("Verifier %s crashed: %s", name, exc, exc_info=True)
            # Spec literal "Verifier crashed: …" is preserved so cross-
            # language callers can do `error.startswith("Verifier crashed")`
            # against the TypeScript and Rust SDKs as well. The verifier's
            # class name is appended in parentheses for diagnosability,
            # mirroring the TypeScript implementation.
            return VerifyResult(
                ok=False,
                error=f"Verifier crashed: {exc} (verifier: {name})",
            )
        if not result.ok:
            return result
    return VerifyResult(ok=True)
