"""Public typed `mcp.pipeline` configuration compiler (0.3-layer-architecture.md §4.2.3).

Enforces the canonical cross-SDK convergence rules:
1. When an explicit prebuilt Executor is supplied alongside a YAML `mcp.pipeline` section,
   the prebuilt Executor takes precedence and a structured warning is emitted.
2. Invalid `mcp.pipeline` YAML structure, unknown strategy names, or invalid step edits
   ALWAYS fail fast at startup — even when a prebuilt Executor is supplied.
3. Under Governed Assembly Mode (default=True; mandatory for all remote/network/multi-tenant
   surfaces), declarative edits or strategies that remove, replace, or weaken Core's
   unbypassable PEP security gates are rejected fail-closed with `PipelineConfigurationError`.
"""

from __future__ import annotations

import logging
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Callable

from apcore.builtin_steps import (
    build_internal_strategy,
    build_minimal_strategy,
    build_performance_strategy,
    build_standard_strategy,
    build_testing_strategy,
    gate_field_violation_message,
    gate_field_violations,
)
from apcore.errors import ModuleError
from apcore.pipeline import BaseStep, ExecutionStrategy, Step, StepNotFoundError
from apcore.registry.registry import Registry

if TYPE_CHECKING:
    from apcore_kit.config.config import Config

__all__ = [
    "PROTECTED_PEP_STEPS",
    "PipelineConfigurationError",
    "StrategyNotFoundError",
    "PipelineCompileOptions",
    "PipelineCompileResult",
    "compile_pipeline_config",
    "build_strategy_from_config",
    "register_step_type",
    "unregister_step_type",
    "registered_step_types",
]


_logger = logging.getLogger("apcore")

_SECURITY_STEPS = frozenset({"acl_check", "approval_gate"})
_CONFIGURABLE_STEP_FIELDS = frozenset({"match_modules", "ignore_errors", "pure", "timeout_ms"})


def _warn_removed_security_steps(pipeline_config: dict[str, Any]) -> None:
    removed = [name for name in pipeline_config.get("remove", []) if name in _SECURITY_STEPS]
    if not removed:
        return
    _logger.warning(
        "pipeline.remove takes %s out of the execution pipeline. Until spec v1.43.0 a "
        "`pipeline:` section was accepted and then ignored, so this removal may not have "
        "been in effect before this release even though it was configured. "
        "%s. See PROTOCOL_SPEC 5.16 requirement 7.",
        " and ".join(repr(name) for name in removed),
        "Inter-module calls are no longer access-checked"
        if "acl_check" in removed
        else "Calls requiring approval are no longer gated",
    )


class PipelineConfigurationError(ModuleError):
    """Raised when declarative `mcp.pipeline` configuration is invalid or violates Governed PEP invariants."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, *, details: dict[str, Any] | None = None) -> None:
        super().__init__(
            code="PIPELINE_CONFIGURATION_ERROR",
            message=message,
            details=details,
        )


class StrategyNotFoundError(ModuleError):
    """Raised when a declarative `mcp.pipeline` strategy name is unknown."""

    _default_retryable: bool | None = False

    def __init__(self, strategy_name: str, *, available: list[str] | None = None) -> None:
        avail = available or []
        super().__init__(
            code="STRATEGY_NOT_FOUND",
            message=f"Unknown pipeline strategy '{strategy_name}'. Available strategies: {avail}",
            details={"strategy_name": strategy_name, "available": avail},
        )

logger = logging.getLogger(__name__)

#: Built-in Core PEP invariant steps that Governed Assembly Mode forbids removing or replacing.
PROTECTED_PEP_STEPS: frozenset[str] = frozenset(
    {
        "context_creation",
        "call_chain_guard",
        "module_lookup",
        "acl_check",
        "input_validation",
        "approval_gate",
        "execute",
        "output_validation",
    }
)

_BUILTIN_STRATEGIES: dict[str, Callable[..., ExecutionStrategy]] = {
    "standard": build_standard_strategy,
    "internal": build_internal_strategy,
    "testing": build_testing_strategy,
    "performance": build_performance_strategy,
    "minimal": build_minimal_strategy,
}

_STEP_TYPE_REGISTRY: dict[str, Callable[[dict[str, Any]], Step]] = {}


def register_step_type(name: str, factory: Callable[[dict[str, Any]], Step]) -> None:
    """Register a custom declarative pipeline step factory by type name."""
    if not name or not isinstance(name, str):
        raise PipelineConfigurationError("Step type name must be a non-empty string")
    _STEP_TYPE_REGISTRY[name] = factory


def unregister_step_type(name: str) -> bool:
    """Unregister a previously registered custom step type."""
    return _STEP_TYPE_REGISTRY.pop(name, None) is not None


def registered_step_types() -> frozenset[str]:
    """Return all currently registered custom step type names."""
    return frozenset(_STEP_TYPE_REGISTRY.keys())


@dataclass(frozen=True)
class PipelineCompileOptions:
    """Typed options for compiling declarative `mcp.pipeline` configuration."""

    governed: bool = True
    prebuilt_executor_present: bool = False
    step_factories: dict[str, Callable[[dict[str, Any]], Step]] = field(default_factory=dict)
    strategy_kwargs: dict[str, Any] = field(default_factory=dict)


@dataclass(frozen=True)
class PipelineCompileResult:
    """Result of compiling declarative `mcp.pipeline` configuration."""

    strategy: ExecutionStrategy
    warnings: tuple[str, ...] = ()
    prebuilt_precedence: bool = False


def _configured_limit(config: Config, key: str) -> int | None:
    value = config.get(key)
    if value is None:
        return None
    if type(value) is not int or value < 1:
        raise PipelineConfigurationError(f"{key} must be a positive integer or null")
    return value


def _validate_project_limits(pipeline: dict[str, Any], config: Config) -> None:
    name_key = "validation.pipeline.step_name_max_length"
    timeout_key = "validation.pipeline.timeout_ms_max"
    max_name = _configured_limit(config, name_key)
    max_timeout = _configured_limit(config, timeout_key)
    if max_name is None and max_timeout is None:
        return

    def check_timeout(name: str, fields: dict[str, Any]) -> None:
        if max_timeout is None or "timeout_ms" not in fields:
            return
        timeout = fields["timeout_ms"]
        if type(timeout) is not int or timeout < 0:
            raise PipelineConfigurationError(f"Step {name!r}: timeout_ms must be a non-negative integer")
        if timeout > max_timeout:
            raise PipelineConfigurationError(f"Step {name!r}: timeout_ms {timeout} exceeds {timeout_key}={max_timeout}")

    configured_steps = pipeline.get("configure")
    if isinstance(configured_steps, dict):
        for name, fields in configured_steps.items():
            if isinstance(fields, dict):
                check_timeout(name, fields)

    for key in ("steps", "insert", "replace"):
        steps = pipeline.get(key)
        if not isinstance(steps, list):
            continue
        for entry in steps:
            if not isinstance(entry, dict):
                continue
            name = entry.get("name")
            if max_name is not None and isinstance(name, str) and len(name) > max_name:
                raise PipelineConfigurationError(f"Step name {name!r} exceeds {name_key}={max_name}")
            check_timeout(name or "<unnamed>", entry)


def compile_pipeline_config(
    pipeline_config: dict[str, Any] | None,
    options: PipelineCompileOptions | None = None,
    *,
    config: Config | None = None,
) -> PipelineCompileResult:
    """Validate and compile declarative `mcp.pipeline` configuration into a Core ExecutionStrategy."""
    opts = options or PipelineCompileOptions()
    strategy_kwargs = dict(opts.strategy_kwargs)
    strategy_kwargs.setdefault("registry", Registry())
    if config is not None and "settings" not in strategy_kwargs:
        from apcore_kit.config.executor_settings import compile_executor_settings

        strategy_kwargs["settings"] = compile_executor_settings(config)
    if pipeline_config is None:
        return PipelineCompileResult(
            strategy=build_standard_strategy(**strategy_kwargs),
            warnings=(),
            prebuilt_precedence=opts.prebuilt_executor_present,
        )
    if not isinstance(pipeline_config, dict):
        raise PipelineConfigurationError("pipeline configuration must be a mapping")
    if config is not None:
        _validate_project_limits(pipeline_config, config)

    strategy_name = pipeline_config.get("strategy", "standard")
    if not isinstance(strategy_name, str) or not strategy_name:
        raise PipelineConfigurationError("pipeline.strategy must be a non-empty string")
    if strategy_name not in _BUILTIN_STRATEGIES:
        raise StrategyNotFoundError(
            strategy_name=strategy_name,
            available=sorted(_BUILTIN_STRATEGIES.keys()),
        )

    strategy = _BUILTIN_STRATEGIES[strategy_name](**strategy_kwargs)

    # Validate governed PEP invariants on base strategy before applying edits.
    if opts.governed:
        present_steps = {s.name for s in strategy.steps}
        missing = sorted(PROTECTED_PEP_STEPS - present_steps)
        if missing:
            raise PipelineConfigurationError(
                f"Strategy '{strategy_name}' cannot be used in Governed Assembly Mode: "
                f"missing required PEP steps {missing}"
            )

    _warn_removed_security_steps(pipeline_config)

    # Process `remove` list
    remove_list = pipeline_config.get("remove", [])
    if remove_list is not None:
        if not isinstance(remove_list, list) or not all(isinstance(s, str) for s in remove_list):
            raise PipelineConfigurationError("pipeline.remove must be a list of step name strings")
        for step_name in remove_list:
            if opts.governed and step_name in PROTECTED_PEP_STEPS:
                raise PipelineConfigurationError(
                    f"Cannot remove protected PEP step '{step_name}' in Governed Assembly Mode"
                )
            try:
                strategy.remove(step_name)
            except StepNotFoundError as exc:
                raise PipelineConfigurationError(f"Cannot remove step '{step_name}': step not found") from exc

    # Process `replace` list
    replace_list = pipeline_config.get("replace", [])
    if replace_list is not None:
        if not isinstance(replace_list, list):
            raise PipelineConfigurationError("pipeline.replace must be a list of step definitions")
        for entry in replace_list:
            if not isinstance(entry, dict) or not isinstance(entry.get("target"), str):
                raise PipelineConfigurationError("Each pipeline.replace entry requires a string 'target'")
            target = entry["target"]
            if opts.governed and target in PROTECTED_PEP_STEPS:
                raise PipelineConfigurationError(
                    f"Cannot replace protected PEP step '{target}' in Governed Assembly Mode"
                )
            step_obj = _instantiate_custom_step(entry, opts.step_factories)
            updated = strategy.replace(target, step_obj)
            if updated is not None:
                strategy = updated

    # Process `insert` and canonical `steps` additions
    _PIPELINE_STEP_ALLOWED_KEYS = frozenset(
        {"name", "type", "handler", "before", "after", "match_modules", "ignore_errors", "pure", "timeout_ms", "config"}
    )
    for section_key in ("insert", "steps"):
        insert_list = pipeline_config.get(section_key)
        if insert_list is None:
            continue
        if not isinstance(insert_list, list):
            raise PipelineConfigurationError(f"pipeline.{section_key} must be a list of step definitions")
        for entry in insert_list:
            if not isinstance(entry, dict):
                raise PipelineConfigurationError(f"Each pipeline.{section_key} entry must be a mapping")
            before = entry.get("before")
            after = entry.get("after")
            if section_key == "steps":
                unknown_keys = sorted(k for k in entry if k not in _PIPELINE_STEP_ALLOWED_KEYS)
                if unknown_keys:
                    raise PipelineConfigurationError(
                        f"Unknown key(s) in pipeline.steps entry: {', '.join(unknown_keys)}"
                    )
                if (before is None) == (after is None):
                    raise PipelineConfigurationError(
                        "pipeline.steps entry must specify exactly one of 'before' or 'after'"
                    )
            elif before is not None and after is not None:
                raise PipelineConfigurationError("pipeline.insert entry cannot specify both 'before' and 'after'")
            step_obj = _instantiate_custom_step(entry, opts.step_factories)
            _apply_step_fields(step_obj, {key: entry[key] for key in _CONFIGURABLE_STEP_FIELDS if key in entry})
            if before is not None:
                updated = strategy.insert_before(str(before), step_obj)
            elif after is not None:
                updated = strategy.insert_after(str(after), step_obj)
            elif strategy.steps:
                updated = strategy.insert_after(strategy.steps[-1].name, step_obj)
            else:
                updated = ExecutionStrategy(strategy.name, [step_obj])
            if updated is not None:
                strategy = updated

    # Process canonical `configure` map (closed 4-field ConfigurableStepFields)
    configure_map = pipeline_config.get("configure")
    if configure_map is not None:
        if not isinstance(configure_map, dict):
            raise PipelineConfigurationError("pipeline.configure must be an object map keyed by step name")
        step_by_name = {s.name: s for s in strategy.steps}
        for step_name, fields in configure_map.items():
            if step_name not in step_by_name:
                raise PipelineConfigurationError(
                    f"pipeline.configure references unknown step '{step_name}' not present in strategy '{strategy_name}'"
                )
            if not isinstance(fields, dict):
                raise PipelineConfigurationError(f"pipeline.configure['{step_name}'] must be a mapping")
            unknown_fields = sorted(k for k in fields if k not in _CONFIGURABLE_STEP_FIELDS)
            if unknown_fields:
                hint = ""
                if any(field in {"requires", "provides"} for field in unknown_fields):
                    hint = (
                        "; requires/provides are part of the step's capability contract "
                        "and are declared by the step implementation, never by config"
                    )
                raise PipelineConfigurationError(
                    f"Unknown configurable field(s) for step '{step_name}': "
                    f"{', '.join(unknown_fields)}. Allowed fields: {', '.join(sorted(_CONFIGURABLE_STEP_FIELDS))}{hint}"
                )
            step_obj = step_by_name[step_name]
            weakening = gate_field_violations(step_obj, fields)
            if weakening:
                raise PipelineConfigurationError(gate_field_violation_message(step_name, weakening))
            if opts.governed and step_name in PROTECTED_PEP_STEPS:
                if fields.get("ignore_errors") is True or "match_modules" in fields:
                    raise PipelineConfigurationError(
                        f"Cannot weaken protected PEP step '{step_name}' in Governed Assembly Mode"
                    )
            _apply_step_fields(step_obj, fields)

    warnings_list: list[str] = []
    if opts.prebuilt_executor_present and pipeline_config:
        msg = (
            "Prebuilt Executor takes precedence over declarative mcp.pipeline configuration; "
            "pipeline configuration was validated fail-fast but will not replace the injected Executor."
        )
        logger.warning(msg)
        warnings_list.append(msg)

    return PipelineCompileResult(
        strategy=strategy,
        warnings=tuple(warnings_list),
        prebuilt_precedence=opts.prebuilt_executor_present,
    )


def build_strategy_from_config(
    pipeline_config: dict[str, Any] | None,
    *,
    governed: bool = True,
    config: Config | None = None,
    **strategy_kwargs: Any,
) -> ExecutionStrategy:
    """Convenience wrapper returning the compiled Core ExecutionStrategy directly."""
    return compile_pipeline_config(
        pipeline_config,
        PipelineCompileOptions(governed=governed, strategy_kwargs=strategy_kwargs),
        config=config,
    ).strategy


def _apply_step_fields(step: Step, fields: dict[str, Any]) -> None:
    for key, value in fields.items():
        if key == "match_modules" and value is not None:
            if not isinstance(value, (list, tuple)) or not all(isinstance(pattern, str) for pattern in value):
                raise PipelineConfigurationError("'match_modules' must be an array of module patterns")
            value = tuple(value)
        setattr(step, key, value)


def _instantiate_custom_step(
    entry: dict[str, Any],
    extra_factories: dict[str, Callable[[dict[str, Any]], Step]],
) -> Step:
    step_type = entry.get("type")
    handler = entry.get("handler")
    options = entry.get("config", {})
    if not isinstance(options, dict):
        raise PipelineConfigurationError("Custom pipeline step config must be a mapping")
    if step_type is not None and (not isinstance(step_type, str) or not step_type):
        raise PipelineConfigurationError("Custom pipeline step type must be a non-empty string")
    factory = extra_factories.get(step_type) or _STEP_TYPE_REGISTRY.get(step_type) if step_type else None
    if factory is not None:
        step = factory(**options) if isinstance(factory, type) and issubclass(factory, BaseStep) else factory(options)
    elif handler is not None:
        import importlib

        if not isinstance(handler, str):
            raise PipelineConfigurationError("Custom pipeline step handler must be a module:class reference")
        module_name, separator, class_name = handler.partition(":")
        if not (module_name and separator and class_name):
            raise PipelineConfigurationError("Custom pipeline step handler must be a module:class reference")
        try:
            handler_class = getattr(importlib.import_module(module_name), class_name)
        except (ImportError, AttributeError) as exc:
            raise PipelineConfigurationError(f"Cannot import pipeline step handler '{handler}'") from exc
        step = handler_class(**options)
    else:
        raise PipelineConfigurationError(f"Unknown custom pipeline step type: '{step_type}'")
    name = entry.get("name")
    if name:
        step.name = name
    return step
