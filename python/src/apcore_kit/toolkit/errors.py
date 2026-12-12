"""Official-layer error code registration for `apcore_kit.toolkit`."""

from __future__ import annotations

from typing import Any

from apcore.errors import ErrorCodeRegistry, ModuleError, OfficialLayerToken

class BindingInvalidTargetError(ModuleError):
    """Raised when a binding target string does not contain a ':' separator."""

    _default_retryable: bool | None = False

    def __init__(self, *, target: str, **kwargs: Any) -> None:
        super().__init__(
            code="BINDING_INVALID_TARGET",
            message=f"Invalid binding target '{target}'. Expected format: 'module.path:callable_name'.",
            details={"target": target},
            **kwargs,
        )


class BindingModuleNotFoundError(ModuleError):
    """Raised when a binding target module cannot be imported."""

    _default_retryable: bool | None = False

    def __init__(self, *, module_path: str, **kwargs: Any) -> None:
        super().__init__(
            code="BINDING_MODULE_NOT_FOUND",
            message=f"Cannot import module '{module_path}'.",
            details={"module_path": module_path},
            **kwargs,
        )


class BindingCallableNotFoundError(ModuleError):
    """Raised when a callable cannot be found in the target module."""

    _default_retryable: bool | None = False

    def __init__(self, *, callable_name: str, module_path: str, **kwargs: Any) -> None:
        super().__init__(
            code="BINDING_CALLABLE_NOT_FOUND",
            message=f"Cannot find callable '{callable_name}' in module '{module_path}'.",
            details={"callable_name": callable_name, "module_path": module_path},
            **kwargs,
        )


class BindingNotCallableError(ModuleError):
    """Raised when a resolved binding target is not callable."""

    _default_retryable: bool | None = False

    def __init__(self, *, target: str, **kwargs: Any) -> None:
        super().__init__(
            code="BINDING_NOT_CALLABLE",
            message=f"Resolved target '{target}' is not callable.",
            details={"target": target},
            **kwargs,
        )


class BindingSchemaInferenceFailedError(ModuleError):
    """Raised when auto-schema mode (explicit or implicit) cannot infer a schema from the target.

    See protocol-spec §5.12.2 and §5.12.5.
    """

    _default_retryable: bool | None = False

    def __init__(
        self,
        *,
        target: str,
        module_id: str | None = None,
        file_path: str | None = None,
        line: int | None = None,
        remediation: str | None = None,
        **kwargs: Any,
    ) -> None:
        loc = ""
        if file_path is not None:
            loc = f"{file_path}"
            if line is not None:
                loc += f":{line}"
            loc += ": "
        mod_part = f"binding '{module_id}' " if module_id else ""
        rem = (
            remediation
            or "target function lacks complete type hints. Add type annotations to all parameters and the return type, or specify input_schema/output_schema explicitly."
        )
        super().__init__(
            code="BINDING_SCHEMA_INFERENCE_FAILED",
            message=(
                f"{loc}{mod_part}auto schema inference failed for target '{target}'. {rem} See protocol-spec §5.12.5"
            ),
            details={
                "target": target,
                "module_id": module_id,
                "file_path": file_path,
                "line": line,
            },
            **kwargs,
        )


# Deprecated alias kept for backward compatibility in 0.19.x; canonical name is
# BindingSchemaInferenceFailedError per protocol-spec §5.12.8.
BindingSchemaMissingError = BindingSchemaInferenceFailedError


class BindingSchemaModeConflictError(ModuleError):
    """Raised when a binding entry specifies multiple schema modes simultaneously.

    See protocol-spec §5.12.2.
    """

    _default_retryable: bool | None = False

    def __init__(
        self,
        *,
        module_id: str,
        modes_listed: list[str],
        file_path: str | None = None,
        line: int | None = None,
        **kwargs: Any,
    ) -> None:
        loc = ""
        if file_path is not None:
            loc = f"{file_path}"
            if line is not None:
                loc += f":{line}"
            loc += ": "
        modes_str = ", ".join(modes_listed)
        super().__init__(
            code="BINDING_SCHEMA_MODE_CONFLICT",
            message=(
                f"{loc}binding '{module_id}' specifies multiple schema modes ({modes_str}). "
                "Choose one. See protocol-spec §5.12.2"
            ),
            details={
                "module_id": module_id,
                "modes_listed": modes_listed,
                "file_path": file_path,
                "line": line,
            },
            **kwargs,
        )


class BindingStrictSchemaIncompatibleError(ModuleError):
    """Raised when auto_schema: strict is requested but inferred schema contains incompatible features.

    See protocol-spec §5.12.5.
    """

    _default_retryable: bool | None = False

    def __init__(
        self,
        *,
        module_id: str,
        features_listed: list[str],
        file_path: str | None = None,
        line: int | None = None,
        **kwargs: Any,
    ) -> None:
        loc = ""
        if file_path is not None:
            loc = f"{file_path}"
            if line is not None:
                loc += f":{line}"
            loc += ": "
        features_str = ", ".join(features_listed)
        super().__init__(
            code="BINDING_STRICT_SCHEMA_INCOMPATIBLE",
            message=(
                f"{loc}binding '{module_id}' uses auto_schema: strict but inferred schema "
                f"contains incompatible features: {features_str}. "
                "See protocol-spec §5.12.5"
            ),
            details={
                "module_id": module_id,
                "features_listed": features_listed,
                "file_path": file_path,
                "line": line,
            },
            **kwargs,
        )


class BindingFileInvalidError(ModuleError):
    """Raised when a binding file has parse errors, missing required fields, or is empty."""

    _default_retryable: bool | None = False

    def __init__(self, *, file_path: str, reason: str, **kwargs: Any) -> None:
        super().__init__(
            code="BINDING_FILE_INVALID",
            message=f"Invalid binding file '{file_path}': {reason}",
            details={"file_path": file_path, "reason": reason},
            **kwargs,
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
