"""APCore Kit `config` layer: Config Bus and Official ACL Authorizer.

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
    "RuleValidationFinding",
    "VisibilityDecision",
    "compile_executor_settings",
    "discover_config_file",
    "register_config_error_codes",
]
