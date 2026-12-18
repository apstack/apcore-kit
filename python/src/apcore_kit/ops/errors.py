"""Official-layer error code registration for `apcore_kit.ops`."""

from __future__ import annotations

from typing import Any

from apcore.errors import ErrorCodeRegistry, ModuleError, OfficialLayerToken
from apcore_kit.config.errors import ConfigKeyRestrictedError

__all__ = [
    "OPS_ERROR_CODES",
    "OPS_ERROR_RECOVERY_METADATA",
    "register_ops_error_codes",
    "ConfigKeyRestrictedError",
    "SysModuleRegistrationError",
    "SysModulesDisabledError",
]

OPS_ERROR_CODES: frozenset[str] = frozenset(
    {
        "SYS_MODULE_REGISTRATION_FAILED",
        "SYS_MODULES_DISABLED",
    }
)

OPS_ERROR_RECOVERY_METADATA: dict[str, dict[str, Any]] = {
    "SYS_MODULE_REGISTRATION_FAILED": {"retryable": False, "user_fixable": False},
    "SYS_MODULES_DISABLED": {"retryable": False, "user_fixable": True},
}


class SysModuleRegistrationError(ModuleError):
    """Raised when strict system module registration fails."""

    _default_retryable: bool | None = False

    def __init__(self, module_id: str, reason: str, **kwargs: Any) -> None:
        super().__init__(
            code="SYS_MODULE_REGISTRATION_FAILED",
            message=f"System module '{module_id}' failed to register: {reason}",
            details={"module_id": module_id, "reason": reason},
            **kwargs,
        )


class SysModulesDisabledError(ModuleError):
    """Raised when a host operation requires system modules to be enabled."""

    _default_retryable: bool | None = False

    def __init__(self, message: str, **kwargs: Any) -> None:
        super().__init__(code="SYS_MODULES_DISABLED", message=message, **kwargs)


def register_ops_error_codes(
    registry: ErrorCodeRegistry,
    token: OfficialLayerToken,
) -> None:
    """Register all `ops` official-layer error codes with Core's trusted ErrorCodeRegistry."""
    registry.register_official_layer(
        token,
        "ops",
        OPS_ERROR_CODES,
        recovery_metadata=OPS_ERROR_RECOVERY_METADATA,
    )
