"""Official-layer error code registration for `apcore_kit.config`."""

from __future__ import annotations

from typing import Any

from apcore.errors import ErrorCodeRegistry, ModuleError, OfficialLayerToken


class ConfigNotFoundError(ModuleError):
    """Raised when a configuration file cannot be found."""

    _default_retryable: bool | None = False

    def __init__(self, config_path: str, **kwargs: Any) -> None:
        super().__init__(
            code="CONFIG_NOT_FOUND",
            message=f"Configuration file not found: {config_path}",
            details={"config_path": config_path},
            **kwargs,
        )


class ConfigError(ModuleError):
    """Raised when configuration is invalid."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, **kwargs: Any) -> None:
        super().__init__(code="CONFIG_INVALID", message=message, **kwargs)


class ConfigKeyRestrictedError(ModuleError):
    """Raised when a caller attempts to read or mutate a restricted configuration key."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, *, key: str | None = None, **kwargs: Any) -> None:
        details = dict(kwargs.pop("details", None) or {})
        if key is not None:
            details.setdefault("key", key)
        super().__init__(code="CONFIG_KEY_RESTRICTED", message=message, details=details, **kwargs)


class ConfigNamespaceDuplicateError(ModuleError):
    """Raised when a namespace name is already registered."""

    _default_retryable: bool | None = False

    def __init__(self, name: str, **kwargs: Any) -> None:
        super().__init__(
            code="CONFIG_NAMESPACE_DUPLICATE",
            message=f"Namespace already registered: {name!r}",
            details={"name": name},
            **kwargs,
        )


class ConfigNamespaceReservedError(ModuleError):
    """Raised when a namespace name is reserved by the framework."""

    _default_retryable: bool | None = False

    def __init__(self, name: str, message: str | None = None, **kwargs: Any) -> None:
        super().__init__(
            code="CONFIG_NAMESPACE_RESERVED",
            message=message or f"Namespace name is reserved: {name!r}",
            details={"name": name},
            **kwargs,
        )


class ConfigEnvPrefixConflictError(ModuleError):
    """Raised when a namespace env_prefix conflicts with an existing one."""

    _default_retryable: bool | None = False

    def __init__(self, env_prefix: str, **kwargs: Any) -> None:
        super().__init__(
            code="CONFIG_ENV_PREFIX_CONFLICT",
            message=f"Environment prefix conflicts with existing registration: {env_prefix!r}",
            details={"env_prefix": env_prefix},
            **kwargs,
        )


class ConfigEnvMapConflictError(ModuleError):
    """Raised when an env_map key is already claimed by another mapping."""

    _default_retryable: bool | None = False

    def __init__(self, env_var: str, owner: str, **kwargs: Any) -> None:
        super().__init__(
            code="CONFIG_ENV_MAP_CONFLICT",
            message=f"Environment variable {env_var!r} is already mapped by {owner!r}",
            details={"env_var": env_var, "owner": owner},
            **kwargs,
        )


class ConfigMountError(ModuleError):
    """Raised when a namespace mount operation is invalid."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, **kwargs: Any) -> None:
        super().__init__(code="CONFIG_MOUNT_ERROR", message=message, **kwargs)


class ConfigBindError(ModuleError):
    """Raised when binding a namespace to a model class fails."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, **kwargs: Any) -> None:
        super().__init__(code="CONFIG_BIND_ERROR", message=message, **kwargs)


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


class ACLRuleError(ModuleError):
    """Raised when an ACL rule or policy document is invalid."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, **kwargs: Any) -> None:
        kwargs.setdefault("user_fixable", True)
        super().__init__(code="ACL_RULE_ERROR", message=message, **kwargs)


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
