"""Structured logging: ContextLogger, RedactionConfig, and ObsLoggingMiddleware."""

from __future__ import annotations

import json
import logging
import re
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from collections.abc import Sequence
from typing import TYPE_CHECKING, Any

from apcore.utils.pattern import match_glob
from apcore.utils.redaction import PROTECTED_LOG_FIELDS as _PROTECTED_LOG_FIELDS

from apcore.utils.redaction import (
    DEFAULT_MAX_REGEX_SCAN_LENGTH,
    DEFAULT_SENSITIVE_KEYS as CORE_SENSITIVE_KEYS,
    REDACTED_VALUE,
    ValuePattern,
    matches_sensitive_key,
    matches_sensitive_value,
    regex_scan_too_long,
    validate_regex_scan_length,
    compile_value_regexes,
)

from apcore.context_keys import invocation_middleware_data
from apcore.middleware.base import Middleware

if TYPE_CHECKING:
    from apcore_kit.config import Config

_LOGGING_STARTS = "_apcore.mw.logging.starts"
DEFAULT_SENSITIVE_KEYS = (*CORE_SENSITIVE_KEYS, "ssn", "credit_card")


_LEVELS = {
    "trace": 0,
    "debug": 10,
    "info": 20,
    "warn": 30,
    "error": 40,
    "fatal": 50,
}

# Bound the log walk and redact a subtree wholesale if that limit is exceeded.
_MAX_REDACTION_DEPTH = 32

# Correlation-ID fields that must NEVER be redacted, by any rule.  Removing or
# scrambling these would break log/trace correlation.  Mirrors the TS
# PROTECTED_LOG_FIELDS and Rust NEVER_REDACT_FIELDS sets.
#
# Re-exported from :mod:`apcore.utils.redaction`, which owns the canonical set:
# the exemption has to hold on BOTH mandated surfaces ("Redaction MUST apply
# both at log emission and at the executor's input/output capture point"), and
# two independent literals is how it came to hold on neither of the recursive
# ones.  Kept importable from this module — it is the documented public name.
PROTECTED_LOG_FIELDS = _PROTECTED_LOG_FIELDS


@dataclass
class RedactionConfig:
    """Runtime-configurable redaction rules for observability logging.

    Applied in addition to schema-level ``x-sensitive`` annotations.
    The union of all matching fields and values is redacted.

    Fields:
        field_patterns: Glob patterns matched against field names (e.g. ``"*password*"``).
        value_patterns: Regex patterns matched against string field values (e.g. ``r"^Bearer .*"``).
        sensitive_keys: Matched case-insensitively against field **names**
            (Issue #43 §5, PROTOCOL_SPEC §10.6.1), per entry: an entry
            containing ``*`` or ``?`` is a glob-dialect pattern (Algorithm
            A25, anchored to the whole name); an entry containing neither is
            a substring match against the normalized name, so a field is
            redacted whenever its name contains it, at any nesting depth.
            ``[``, ``]``, ``{``, ``}`` and ``\\`` are literals, never a
            character class.
        regex_patterns: Regex patterns matched against **string** field
            **values** (Issue #43 §5, PROTOCOL_SPEC §10.6.1).  Matched values
            are replaced with ``replacement``.  Compiled once here, with
            ``re.IGNORECASE``.  A non-string value is never tested and never
            stringified in order to test it (§10.6.1 requirement 2).
        replacement: Substitution string for redacted values; default ``"***REDACTED***"``.

    Two derived fields are computed at construction and are not constructor
    arguments:

        compiled_regex_patterns: ``regex_patterns`` compiled once, per
            §10.6.1 requirement 5 — "compilation SHOULD happen once, when the
            configuration is read, so the diagnostic fires at load rather than
            per log record".  Use this on any hot path.
        invalid_regex_patterns: ``(pattern, engine message)`` for every entry
            that did not compile, for ``validate_config()`` to report
            (§10.6.1 requirement 4).

    Mutating ``regex_patterns`` after construction does **not** recompile.
    That is the point of compiling here: the list is read once, where the
    configuration is, and the requirement-4 diagnostic is raised once for that
    configuration.  Build a new instance to change the patterns.
    """

    field_patterns: list[str] = field(default_factory=list)
    value_patterns: list[str] = field(default_factory=list)
    sensitive_keys: Sequence[str] = field(default_factory=lambda: list(DEFAULT_SENSITIVE_KEYS))
    regex_patterns: Sequence[ValuePattern] = field(default_factory=list)
    replacement: str = REDACTED_VALUE
    max_regex_scan_length: int = DEFAULT_MAX_REGEX_SCAN_LENGTH

    enabled: bool = True

    compiled_regex_patterns: list[re.Pattern[str]] = field(init=False, repr=False, compare=False)
    invalid_regex_patterns: list[tuple[str, str]] = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        """Compile ``regex_patterns`` once, reporting the ones that will not.

        PROTOCOL_SPEC §10.6.1 requirement 5. The de-duplication that keeps the
        requirement-4 diagnostic to one line per bad pattern is scoped to this
        construction and nothing wider: the module-level ``set`` this replaced
        was never cleared, so the *second* configuration to carry the same
        broken pattern was told nothing — the reload case and the multi-tenant
        case, which are the two where an operator most needs telling.
        """
        validate_regex_scan_length(self.max_regex_scan_length)
        self.compiled_regex_patterns, self.invalid_regex_patterns = compile_value_regexes(self.regex_patterns)

    @classmethod
    def from_raw(
        cls,
        *,
        enabled: bool = True,
        sensitive_keys: Sequence[str] | None = None,
        regex_patterns: Sequence[ValuePattern] | None = None,
        replacement: str = REDACTED_VALUE,
        max_regex_scan_length: int = DEFAULT_MAX_REGEX_SCAN_LENGTH,
    ) -> RedactionConfig:
        return cls(
            sensitive_keys=list(DEFAULT_SENSITIVE_KEYS if sensitive_keys is None else sensitive_keys),
            regex_patterns=list(regex_patterns or ()),
            replacement=replacement,
            max_regex_scan_length=max_regex_scan_length,
            enabled=enabled,
        )

    @classmethod
    def default(cls) -> RedactionConfig:
        return cls()

    def redact_value(self, value: Any) -> Any:
        return _redact_secrets_recursive(value, config=self)

    def redact_mapping(self, data: dict[str, Any]) -> dict[str, Any]:
        return _redact_secrets_recursive(data, config=self) if self.enabled else dict(data)


def _apply_redaction_config(data: dict[str, Any], config: RedactionConfig) -> dict[str, Any]:
    """Return a new dict with fields/values matching RedactionConfig replaced.

    Fields named in :data:`PROTECTED_LOG_FIELDS` are exempt from field-pattern
    matching so user-supplied glob patterns (e.g. ``*_id``) cannot scramble
    correlation identifiers required for log/trace stitching.

    Issue #43 §5: redaction is the **union** of legacy ``field_patterns`` /
    ``value_patterns`` and the new ``sensitive_keys`` (case-insensitive
    substring) / ``regex_patterns`` (case-insensitive value regex) lists.
    """
    if not config.enabled:
        return dict(data)
    result: dict[str, Any] = {}
    for key, value in data.items():
        if not isinstance(key, str) or key in PROTECTED_LOG_FIELDS:
            result[key] = value
            continue
        # Legacy programmatic `field_patterns` is the same surface as
        # `sensitive_keys` and takes the same matcher (A25, 9.2.3). It stays
        # case-SENSITIVE, as it has always been; only the dialect changes.
        field_match = any(match_glob(pattern, key) for pattern in config.field_patterns)
        # §10.6.1 requirement 2 binds the legacy value rule as much as
        # `regex_patterns`: string values only, never a stringified number or container.
        value_match = (
            isinstance(value, str)
            and bool(config.value_patterns)
            and (
                regex_scan_too_long(value, config.max_regex_scan_length)
                or any(re.search(pattern, value) for pattern in config.value_patterns)
            )
        )
        sensitive_key_match = matches_sensitive_key(key, config.sensitive_keys)
        regex_value_match = matches_sensitive_value(value, config.compiled_regex_patterns, config.max_regex_scan_length)
        if field_match or value_match or sensitive_key_match or regex_value_match:
            result[key] = config.replacement
        else:
            result[key] = value
    return result


def _redact_secrets_recursive(
    value: Any,
    depth: int = 0,
    config: RedactionConfig | None = None,
    ancestors: frozenset[int] = frozenset(),
) -> Any:
    """Redact nested records with a bounded walk that closes on truncation."""
    config = config if config is not None else RedactionConfig.default()
    if not config.enabled:
        return value
    if isinstance(value, (dict, list)):
        if id(value) in ancestors:
            return "[Circular]"
        if depth > _MAX_REDACTION_DEPTH:
            return config.replacement
        ancestors = ancestors | {id(value)}
        if isinstance(value, list):
            return [_redact_secrets_recursive(item, depth + 1, config, ancestors) for item in value]

        fields = _apply_redaction_config(value, config)
        return {
            key: (
                _redact_secrets_recursive(item, depth + 1, config, ancestors)
                if isinstance(item, (dict, list)) or not isinstance(key, str)
                else item
            )
            for key, item in fields.items()
        }
    return (
        config.replacement
        if matches_sensitive_value(value, config.compiled_regex_patterns, config.max_regex_scan_length)
        else value
    )


class ContextLogger:
    """Structured logger using the host logger or an explicit record writer."""

    def __init__(
        self,
        name: str = "apcore_kit.ops",
        *,
        logger: logging.Logger | None = None,
        redaction: RedactionConfig | None = None,
        format: str | None = None,
        output_format: str = "json",
        level: str | None = None,
        redact_sensitive: bool = True,
        output: Any = None,
        redaction_config: RedactionConfig | None = None,
    ) -> None:
        self._name = name
        self._output_format = output_format if format is None else format
        self._level = level or "info"
        self._level_value = _LEVELS.get(self._level, 20)
        self._redact_sensitive = redact_sensitive
        self._logger = logger if logger is not None else logging.getLogger(name)
        self._output = output
        self._redaction_config = redaction_config or redaction or RedactionConfig.default()
        self._trace_id: str | None = None
        self._module_id: str | None = None
        self._caller_id: str | None = None

    @classmethod
    def from_context(cls, context: Any, name: str, **kwargs: Any) -> ContextLogger:
        """Create a logger bound to the context's correlation identifiers."""
        logger = cls(name=name, **kwargs)
        logger._trace_id = context.trace_id
        logger._module_id = context.call_chain[-1] if context.call_chain else None
        logger._caller_id = context.caller_id
        return logger

    def _emit(
        self,
        level: str,
        message: str,
        extra: dict[str, Any] | None,
        context: Any | None = None,
        *,
        redaction: RedactionConfig | None = None,
    ) -> dict[str, Any]:
        fields = extra if extra is not None else {}
        if self._redact_sensitive:
            fields = (redaction or self._redaction_config).redact_mapping(fields)
        if _LEVELS[level] < self._level_value:
            return fields

        trace_id = getattr(context, "trace_id", None) or self._trace_id
        caller_id = getattr(context, "caller_id", None) or self._caller_id
        module_id = fields.get("module_id", self._module_id)
        if self._output is None:
            merged = dict(fields)
            if trace_id is not None:
                merged.setdefault("trace_id", trace_id)
            if caller_id is not None:
                merged.setdefault("caller_id", caller_id)
            self._logger.log(_LEVELS[level], message, extra=merged)
            return merged

        now = datetime.now(timezone.utc)
        if self._output_format == "json":
            self._output.write(json.dumps({
                "timestamp": now.isoformat(),
                "level": level,
                "message": message,
                "trace_id": trace_id,
                "module_id": module_id,
                "caller_id": caller_id,
                "logger": self._name,
                "extra": fields if extra is not None else None,
            }, default=str) + "\n")
        else:
            ts = now.strftime("%Y-%m-%d %H:%M:%S")
            extras = "".join(f" {key}={value}" for key, value in fields.items())
            self._output.write(
                f"{ts} [{level.upper()}] [trace={trace_id or 'none'}] "
                f"[module={module_id or 'none'}] {message}{extras}\n"
            )
        return fields

    def trace(self, message: str, extra: dict[str, Any] | None = None) -> None:
        self._emit("trace", message, extra)

    def debug(self, message: str, extra: dict[str, Any] | None = None) -> None:
        self._emit("debug", message, extra)

    def info(
        self, message: str, extra: dict[str, Any] | None = None, *, context: Any = None, **fields: Any
    ) -> dict[str, Any]:
        return self._emit("info", message, {**(extra or {}), **fields} if fields else extra, context)

    def warning(
        self, message: str, extra: dict[str, Any] | None = None, *, context: Any = None, **fields: Any
    ) -> dict[str, Any]:
        return self._emit("warn", message, {**(extra or {}), **fields} if fields else extra, context)

    warn = warning

    def error(
        self, message: str, extra: dict[str, Any] | None = None, *, context: Any = None, **fields: Any
    ) -> dict[str, Any]:
        return self._emit("error", message, {**(extra or {}), **fields} if fields else extra, context)

    def fatal(self, message: str, extra: dict[str, Any] | None = None) -> None:
        self._emit("fatal", message, extra)


class ObsLoggingMiddleware(Middleware):
    """Log captured data from legacy hooks and governed outcome observers."""

    def __init__(
        self,
        logger: ContextLogger | None = None,
        log_inputs: bool = True,
        log_outputs: bool = True,
        redaction_config: RedactionConfig | None = None,
        *,
        context_logger: ContextLogger | None = None,
        priority: int = 700,
    ) -> None:
        super().__init__(priority=priority)
        self._logger = context_logger or logger or ContextLogger(name="apcore_kit.ops.logging")
        self._log_inputs = log_inputs
        self._log_outputs = log_outputs
        self._redaction_config = redaction_config

    def before(self, module_id: str, inputs: dict[str, Any], context: Any) -> None:
        invocation_middleware_data(context).setdefault(_LOGGING_STARTS, []).append(time.monotonic())
        fields: dict[str, Any] = {"module_id": module_id}
        captured = getattr(context, "redacted_inputs", None)
        if self._log_inputs and captured is not None:
            fields["inputs"] = captured
        self._logger._emit("info", "Module call started", fields, context, redaction=self._redaction_config)

    @staticmethod
    def _duration_ms(context: Any) -> float | None:
        starts = invocation_middleware_data(context).get(_LOGGING_STARTS)
        start = starts.pop() if starts else None
        governed_duration = getattr(context, "execution_duration_ms", None)
        if governed_duration is not None:
            return float(governed_duration)
        return (time.monotonic() - start) * 1000.0 if start is not None else None

    def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Any) -> None:
        duration = self._duration_ms(context)
        if duration is None:
            return
        fields: dict[str, Any] = {"module_id": module_id, "duration_ms": duration}
        if self._log_inputs and getattr(context, "execution_duration_ms", None) is not None and context.redacted_inputs is not None:
            fields["inputs"] = context.redacted_inputs
        captured = getattr(context, "redacted_output", None)
        if self._log_outputs and captured is not None:
            fields["output"] = captured
        self._logger._emit("info", "Module call completed", fields, context, redaction=self._redaction_config)

    def on_error(self, module_id: str, inputs: dict[str, Any], error: Exception, context: Any) -> None:
        duration = self._duration_ms(context)
        if duration is None:
            return
        fields: dict[str, Any] = {
            "module_id": module_id,
            "duration_ms": duration,
            "error_type": type(error).__name__,
            "error_message": str(error),
        }
        captured = getattr(context, "redacted_inputs", None)
        if self._log_inputs and captured is not None:
            fields["inputs"] = captured
        self._logger._emit("error", "Module call failed", fields, context, redaction=self._redaction_config)


def compile_context_log_redaction(config: Config) -> RedactionConfig:
    """Compile the host's configuration into Kit log rules."""
    from apcore_kit.config.executor_settings import _read_redaction_parameters

    with config._lock:
        keys, patterns, replacement, scan_limit = _read_redaction_parameters(config)
    return RedactionConfig.from_raw(
        sensitive_keys=keys, regex_patterns=patterns, replacement=replacement, max_regex_scan_length=scan_limit
    )


__all__ = ["ContextLogger", "DEFAULT_SENSITIVE_KEYS", "ObsLoggingMiddleware", "RedactionConfig", "compile_context_log_redaction"]
