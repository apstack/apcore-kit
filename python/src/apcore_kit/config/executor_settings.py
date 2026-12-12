"""Compile Kit host settings for the Core executor."""

from __future__ import annotations

from typing import TYPE_CHECKING

from apcore.executor import ExecutorSettings
from apcore.utils.redaction import AuditRedactionSettings, compile_value_regexes

if TYPE_CHECKING:
    from apcore_kit.config.config import Config


def compile_executor_settings(config: Config) -> ExecutorSettings:
    """Compile one host configuration snapshot into typed Core settings."""
    defaults = ExecutorSettings()
    with config._lock:
        default_timeout = config._read_value("executor.default_timeout")
        global_timeout = config._read_value("executor.global_timeout")
        max_call_depth = config._read_value("executor.max_call_depth")
        max_module_repeat = config._read_value("executor.max_module_repeat")
        merge_depth = config._read_value("stream.max_merge_depth")
        parameters = _read_redaction_parameters(config)
    redaction = _compile_audit_redaction(parameters)
    return ExecutorSettings(
        default_timeout_ms=defaults.default_timeout_ms if default_timeout is None else default_timeout,
        global_timeout_ms=defaults.global_timeout_ms if global_timeout is None else global_timeout,
        max_call_depth=defaults.max_call_depth if max_call_depth is None else max_call_depth,
        max_module_repeat=defaults.max_module_repeat if max_module_repeat is None else max_module_repeat,
        max_stream_merge_depth=(
            merge_depth if type(merge_depth) is int and merge_depth > 0 else defaults.max_stream_merge_depth
        ),
        audit_redaction=redaction,
    )


_RedactionParameters = tuple[tuple[str, ...], list[str], str, int]


def _read_redaction_parameters(config: Config) -> _RedactionParameters:
    defaults = AuditRedactionSettings()
    sensitive_keys = config._read_value("obs.redaction.sensitive_keys")
    return (
        defaults.sensitive_keys if sensitive_keys is None else tuple(sensitive_keys),
        list(config._read_value("obs.redaction.regex_patterns") or ()),
        str(config._read_value("obs.redaction.replacement") or defaults.replacement),
        config._read_value("obs.redaction.max_regex_scan_length", defaults.max_regex_scan_length),
    )


def _compile_audit_redaction(parameters: _RedactionParameters) -> AuditRedactionSettings:
    keys, patterns, replacement, scan_limit = parameters
    compiled, _ = compile_value_regexes(patterns)
    return AuditRedactionSettings(keys, tuple(compiled), replacement, scan_limit)
