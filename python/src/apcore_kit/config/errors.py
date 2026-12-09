"""Official-layer error code registration for `apcore_kit.config`."""

from __future__ import annotations

from typing import Any

from apcore.errors import (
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
    ErrorCodeRegistry,
    OfficialLayerToken,
)

__all__ = [
    "CONFIG_ERROR_CODES",
    "CONFIG_ERROR_RECOVERY_METADATA",
    "register_config_error_codes",
    "ACLRuleError",
    "ConfigBindError",
    "ConfigEnvMapConflictError",
    "ConfigEnvPrefixConflictError",
    "ConfigError",
    "ConfigKeyRestrictedError",
    "ConfigMountError",
    "ConfigNamespaceDuplicateError",
    "ConfigNamespaceReservedError",
    "ConfigNotFoundError",
]

CONFIG_ERROR_CODES: frozenset[str] = frozenset(
    {
        "CONFIG_NOT_FOUND",
        "CONFIG_INVALID",
        "CONFIG_KEY_RESTRICTED",
        "CONFIG_NAMESPACE_DUPLICATE",
        "CONFIG_NAMESPACE_RESERVED",
        "CONFIG_ENV_PREFIX_CONFLICT",
        "CONFIG_MOUNT_ERROR",
        "CONFIG_BIND_ERROR",
        "CONFIG_ENV_MAP_CONFLICT",
        "ACL_RULE_ERROR",
    }
)

CONFIG_ERROR_RECOVERY_METADATA: dict[str, dict[str, Any]] = {
    code: {"retryable": False, "user_fixable": True} for code in sorted(CONFIG_ERROR_CODES)
}


def register_config_error_codes(
    registry: ErrorCodeRegistry,
    token: OfficialLayerToken,
) -> None:
    """Register all `config` official-layer error codes with Core's trusted ErrorCodeRegistry."""
    registry.register_official_layer(
        token,
        "config",
        CONFIG_ERROR_CODES,
        recovery_metadata=CONFIG_ERROR_RECOVERY_METADATA,
    )
