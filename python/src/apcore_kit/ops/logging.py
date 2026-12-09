"""Structured ContextLogger, RedactionConfig, and ObsLoggingMiddleware for `apcore_kit.ops`.

Preserves correlation fields (`PROTECTED_LOG_FIELDS`: trace_id, span_id, caller_id,
module_id, target_id) unconditionally and uses only public Core utilities.
"""

from __future__ import annotations

import logging
import re
import time
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any

from apcore.context_keys import LOGGING_STARTS
from apcore.middleware.base import Middleware
from apcore.utils.pattern import match_glob
from apcore.utils.redaction import (
    DEFAULT_MAX_REGEX_SCAN_LENGTH,
    PROTECTED_LOG_FIELDS,
    REDACTED_VALUE,
)

__all__ = [
    "DEFAULT_SENSITIVE_KEYS",
    "RedactionConfig",
    "ContextLogger",
    "ObsLoggingMiddleware",
]

DEFAULT_SENSITIVE_KEYS: tuple[str, ...] = (
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "authorization",
    "credential",
    "ssn",
    "credit_card",
    "_secret_*",
)


def _key_matches(key: str, patterns: Sequence[str]) -> bool:
    lower = key.lower()
    for pat in patterns:
        p = pat.lower()
        if "*" in p or "?" in p:
            if match_glob(p, lower):
                return True
        elif p in lower:
            return True
    return False


@dataclass(frozen=True)
class RedactionConfig:
    """Configuration for log-field and value redaction."""

    enabled: bool = True
    sensitive_keys: tuple[str, ...] = DEFAULT_SENSITIVE_KEYS
    regex_patterns: tuple[re.Pattern[str], ...] = ()
    replacement: str = REDACTED_VALUE
    max_regex_scan_length: int = DEFAULT_MAX_REGEX_SCAN_LENGTH

    @classmethod
    def from_raw(
        cls,
        *,
        enabled: bool = True,
        sensitive_keys: Sequence[str] | None = None,
        regex_patterns: Sequence[str | re.Pattern[str]] | None = None,
        replacement: str = REDACTED_VALUE,
        max_regex_scan_length: int = DEFAULT_MAX_REGEX_SCAN_LENGTH,
    ) -> RedactionConfig:
        keys = tuple(DEFAULT_SENSITIVE_KEYS if sensitive_keys is None else sensitive_keys)
        compiled: list[re.Pattern[str]] = []
        for pat in regex_patterns or ():
            if isinstance(pat, re.Pattern):
                compiled.append(pat)
            else:
                compiled.append(re.compile(pat, re.IGNORECASE))
        return cls(
            enabled=enabled,
            sensitive_keys=keys,
            regex_patterns=tuple(compiled),
            replacement=replacement,
            max_regex_scan_length=max_regex_scan_length,
        )

    def redact_value(self, value: Any) -> Any:
        if not self.enabled or not self.regex_patterns or not isinstance(value, str):
            return value
        if len(value.encode("utf-8", errors="ignore")) > self.max_regex_scan_length:
            return self.replacement
        for pat in self.regex_patterns:
            if pat.search(value):
                return self.replacement
        return value

    def redact_mapping(self, data: dict[str, Any]) -> dict[str, Any]:
        if not self.enabled:
            return dict(data)
        return self._redact_dict(data, seen=set())

    def _redact_dict(self, data: dict[str, Any], *, seen: set[int]) -> dict[str, Any]:
        obj_id = id(data)
        if obj_id in seen:
            return {}
        seen = seen | {obj_id}
        out: dict[str, Any] = {}
        for k, v in data.items():
            key_str = str(k)
            if key_str in PROTECTED_LOG_FIELDS:
                out[k] = v
                continue
            if _key_matches(key_str, self.sensitive_keys):
                out[k] = self.replacement
            elif isinstance(v, dict):
                out[k] = self._redact_dict(v, seen=seen)
            elif isinstance(v, list):
                out[k] = [
                    self._redact_dict(item, seen=seen) if isinstance(item, dict) else self.redact_value(item)
                    for item in v
                ]
            else:
                out[k] = self.redact_value(v)
        return out


class ContextLogger:
    """Structured context-aware logger with built-in sensitive field redaction."""

    def __init__(
        self,
        name: str = "apcore_kit.ops",
        *,
        logger: logging.Logger | None = None,
        redaction: RedactionConfig | None = None,
    ) -> None:
        self._logger = logger or logging.getLogger(name)
        self._redaction = redaction or RedactionConfig()

    def _build_extra(self, context: Any | None, fields: dict[str, Any]) -> dict[str, Any]:
        merged = dict(fields)
        if context is not None:
            if getattr(context, "trace_id", None) is not None:
                merged.setdefault("trace_id", context.trace_id)
            if getattr(context, "caller_id", None) is not None:
                merged.setdefault("caller_id", context.caller_id)
        return self._redaction.redact_mapping(merged)

    def info(self, message: str, *, context: Any | None = None, **fields: Any) -> dict[str, Any]:
        extra = self._build_extra(context, fields)
        self._logger.info(message, extra=extra)
        return extra

    def warning(self, message: str, *, context: Any | None = None, **fields: Any) -> dict[str, Any]:
        extra = self._build_extra(context, fields)
        self._logger.warning(message, extra=extra)
        return extra

    def error(self, message: str, *, context: Any | None = None, **fields: Any) -> dict[str, Any]:
        extra = self._build_extra(context, fields)
        self._logger.error(message, extra=extra)
        return extra


class ObsLoggingMiddleware(Middleware):
    """Structured observability logging middleware using `ContextLogger`."""

    def __init__(
        self,
        context_logger: ContextLogger | None = None,
        *,
        priority: int = 700,
    ) -> None:
        super().__init__(priority=priority)
        self._context_logger = context_logger or ContextLogger()

    def before(self, module_id: str, inputs: dict[str, Any], context: Any) -> None:
        starts = LOGGING_STARTS.get(context, default=None)
        if not isinstance(starts, list):
            starts = []
            LOGGING_STARTS.set(context, starts)
        starts.append(time.monotonic())
        self._context_logger.info(
            f"START {module_id}",
            context=context,
            module_id=module_id,
            inputs=getattr(context, "redacted_inputs", None),
        )
        return None

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Any,
    ) -> None:
        starts = LOGGING_STARTS.get(context, default=None)
        duration_ms = (time.monotonic() - starts.pop()) * 1000.0 if isinstance(starts, list) and starts else 0.0
        self._context_logger.info(
            f"END {module_id}",
            context=context,
            module_id=module_id,
            duration_ms=duration_ms,
            output=getattr(context, "redacted_output", None),
        )
        return None

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Any,
    ) -> None:
        starts = LOGGING_STARTS.get(context, default=None)
        duration_ms = (time.monotonic() - starts.pop()) * 1000.0 if isinstance(starts, list) and starts else 0.0
        self._context_logger.error(
            f"ERROR {module_id}: {error}",
            context=context,
            module_id=module_id,
            duration_ms=duration_ms,
            error=str(error),
        )
        return None
