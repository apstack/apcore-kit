"""Canonical JSON encoding for pack manifests."""

from __future__ import annotations

import json
import math
from typing import Any

__all__ = ["PackError", "canonicalize_json"]

_MAX_DEPTH = 64
_SAFE_INTEGER = 9_007_199_254_740_991


class PackError(Exception):
    """A pack manifest is invalid."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code


def _parse_int(text: str) -> int | float:
    value = int(text)
    return value if abs(value) <= _SAFE_INTEGER else float(text)


def _parse_float(text: str) -> float:
    return float(text)


def _reject_constant(text: str) -> Any:
    raise PackError("PACK_INVALID_MANIFEST", f"invalid JSON number {text}")


def _pairs_hook(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            raise PackError("PACK_INVALID_MANIFEST", f"duplicate key {key!r}")
        out[key] = value
    return out


def _check_strings(value: Any) -> None:
    if isinstance(value, str):
        for char in value:
            if 0xD800 <= ord(char) <= 0xDFFF:
                raise PackError("PACK_INVALID_MANIFEST", "lone surrogate in string")
    elif isinstance(value, list):
        for item in value:
            _check_strings(item)
    elif isinstance(value, dict):
        for key, item in value.items():
            _check_strings(key)
            _check_strings(item)


def _depth(value: Any) -> int:
    if isinstance(value, list):
        return 1 + max((_depth(item) for item in value), default=0)
    if isinstance(value, dict):
        return 1 + max((_depth(item) for item in value.values()), default=0)
    return 0


def _number(value: int | float) -> str:
    if isinstance(value, int):
        return str(value)
    if not math.isfinite(value):
        raise PackError("PACK_INVALID_MANIFEST", "non-finite number")
    if value == 0:
        return "0"
    if value.is_integer() and abs(value) < 1e21:
        return str(int(value))
    text = repr(value)
    if "e" in text or "E" in text:
        if 1e-6 <= abs(value) < 1e21:
            text = format(value, "f").rstrip("0").rstrip(".")
        else:
            mantissa, exponent = text.lower().split("e", 1)
            sign = "+"
            if exponent.startswith(("+", "-")):
                sign, exponent = exponent[0], exponent[1:]
            exponent = exponent.lstrip("0") or "0"
            mantissa = mantissa.rstrip("0").rstrip(".") if "." in mantissa else mantissa
            text = f"{mantissa}e{sign}{exponent}" if sign == "+" else f"{mantissa}e-{exponent}"
    return text


def _dump(value: Any) -> str:
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return _number(value)
    if isinstance(value, list):
        return "[" + ",".join(_dump(item) for item in value) + "]"
    if isinstance(value, dict):
        keys = sorted(value, key=lambda key: key.encode("utf-16-be"))
        return "{" + ",".join(
            f"{json.dumps(key, ensure_ascii=False)}:{_dump(value[key])}" for key in keys
        ) + "}"
    raise PackError("PACK_INVALID_MANIFEST", f"unsupported JSON value {type(value).__name__}")


def canonicalize_json(raw_json: str) -> str:
    """Parse *raw_json* with pack rules and return canonical JSON bytes."""
    try:
        value = json.loads(
            raw_json,
            object_pairs_hook=_pairs_hook,
            parse_int=_parse_int,
            parse_float=_parse_float,
            parse_constant=_reject_constant,
        )
    except PackError:
        raise
    except (ValueError, RecursionError) as exc:
        raise PackError("PACK_INVALID_MANIFEST", str(exc)) from exc
    _check_strings(value)
    if _depth(value) > _MAX_DEPTH:
        raise PackError("PACK_INVALID_MANIFEST", "maximum depth exceeded")
    return _dump(value)
