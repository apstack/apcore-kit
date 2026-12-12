"""APCore Kit `config` layer: Config Bus, Official ACL Authorizer, typed `mcp.pipeline` compiler,
and host-supplied `MiddlewareFactoryRegistry`.

Depends strictly on `apcore` (Core) — zero `runtime`, `ops`, `toolkit`, `packs`, `app`, or surface imports.
"""

from __future__ import annotations

from apcore_kit.config.acl import (
    ACL,
    AUDIT_EVENT_NAME,
    ACLRule,
    AccessDecision,
    AuditEntry,
    RuleValidationFinding,
    VisibilityDecision,
)
from apcore_kit.config.acl_handlers import ACLConditionHandler, ConditionOutcome
from apcore_kit.config.authorizer import ACLAuthorizer
from apcore_kit.config.config import Config, discover_config_file
from apcore_kit.config.errors import (
    CONFIG_ERROR_CODES,
    CONFIG_ERROR_RECOVERY_METADATA,
    ACLRuleError,
    ConfigBindError,
    ConfigEnvMapConflictError,
    ConfigEnvPrefixConflictError,
    ConfigError,
    ConfigKeyRestrictedError,
    ConfigMountError,
    ConfigNamespaceDuplicateError,
    ConfigNamespaceReservedError,
    ConfigNotFoundError,
    register_config_error_codes,
)
from apcore_kit.config.governance_projection import GovernanceProjection
from apcore_kit.config.middleware_registry import MiddlewareFactory, MiddlewareFactoryRegistry
from apcore_kit.config.pipeline import (
    PROTECTED_PEP_STEPS,
    PipelineCompileOptions,
    PipelineCompileResult,
    PipelineConfigurationError,
    StrategyNotFoundError,
    build_strategy_from_config,
    compile_pipeline_config,
    register_step_type,
    registered_step_types,
    unregister_step_type,
)

from apcore_kit.config.executor_settings import compile_executor_settings

__all__ = [
    "ACL",
    "AUDIT_EVENT_NAME",
    "ACLAuthorizer",
    "ACLConditionHandler",
    "ACLRule",
    "ACLRuleError",
    "AccessDecision",
    "AuditEntry",
    "CONFIG_ERROR_CODES",
    "CONFIG_ERROR_RECOVERY_METADATA",
    "ConditionOutcome",
    "Config",
    "ConfigBindError",
    "ConfigEnvMapConflictError",
    "ConfigEnvPrefixConflictError",
    "ConfigError",
    "ConfigKeyRestrictedError",
    "ConfigMountError",
    "ConfigNamespaceDuplicateError",
    "ConfigNamespaceReservedError",
    "ConfigNotFoundError",
    "GovernanceProjection",
    "MiddlewareFactory",
    "MiddlewareFactoryRegistry",
    "PROTECTED_PEP_STEPS",
    "PipelineCompileOptions",
    "PipelineCompileResult",
    "PipelineConfigurationError",
    "RuleValidationFinding",
    "StrategyNotFoundError",
    "VisibilityDecision",
    "build_strategy_from_config",
    "compile_executor_settings",
    "compile_pipeline_config",
    "discover_config_file",
    "register_config_error_codes",
    "register_step_type",
    "registered_step_types",
    "unregister_step_type",
]
