"""Official-layer error code registration for `apcore_kit.toolkit`."""

from __future__ import annotations

from typing import Any

from apcore.errors import (
    BindingCallableNotFoundError,
    BindingFileInvalidError,
    BindingInvalidTargetError,
    BindingModuleNotFoundError,
    BindingNotCallableError,
    BindingSchemaInferenceFailedError,
    BindingSchemaModeConflictError,
    BindingStrictSchemaIncompatibleError,
    ErrorCodeRegistry,
    OfficialLayerToken,
)

__all__ = [
    "TOOLKIT_ERROR_CODES",
    "TOOLKIT_ERROR_RECOVERY_METADATA",
    "register_toolkit_error_codes",
    "BindingCallableNotFoundError",
    "BindingFileInvalidError",
    "BindingInvalidTargetError",
    "BindingModuleNotFoundError",
    "BindingNotCallableError",
    "BindingSchemaInferenceFailedError",
    "BindingSchemaModeConflictError",
    "BindingStrictSchemaIncompatibleError",
]

TOOLKIT_ERROR_CODES: frozenset[str] = frozenset(
    {
        "BINDING_INVALID_TARGET",
        "BINDING_MODULE_NOT_FOUND",
        "BINDING_CALLABLE_NOT_FOUND",
        "BINDING_NOT_CALLABLE",
        "BINDING_SCHEMA_MISSING",
        "BINDING_SCHEMA_INFERENCE_FAILED",
        "BINDING_SCHEMA_MODE_CONFLICT",
        "BINDING_STRICT_SCHEMA_INCOMPATIBLE",
        "BINDING_FILE_INVALID",
    }
)

TOOLKIT_ERROR_RECOVERY_METADATA: dict[str, dict[str, Any]] = {
    "BINDING_INVALID_TARGET": {"retryable": False, "user_fixable": True},
    "BINDING_MODULE_NOT_FOUND": {"retryable": False, "user_fixable": True},
    "BINDING_CALLABLE_NOT_FOUND": {"retryable": False, "user_fixable": True},
    "BINDING_NOT_CALLABLE": {"retryable": False, "user_fixable": True},
    "BINDING_SCHEMA_MISSING": {"retryable": False, "user_fixable": True},
    "BINDING_SCHEMA_INFERENCE_FAILED": {"retryable": False, "user_fixable": True},
    "BINDING_SCHEMA_MODE_CONFLICT": {"retryable": False, "user_fixable": True},
    "BINDING_STRICT_SCHEMA_INCOMPATIBLE": {"retryable": False, "user_fixable": True},
    "BINDING_FILE_INVALID": {"retryable": False, "user_fixable": True},
}


def register_toolkit_error_codes(
    registry: ErrorCodeRegistry,
    token: OfficialLayerToken,
) -> None:
    """Register all `toolkit` official-layer error codes with Core's trusted ErrorCodeRegistry."""
    registry.register_official_layer(
        token,
        "toolkit",
        TOOLKIT_ERROR_CODES,
        recovery_metadata=TOOLKIT_ERROR_RECOVERY_METADATA,
    )
