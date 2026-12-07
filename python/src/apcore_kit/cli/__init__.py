"""apcore-cli: CLI adapter for the apcore module ecosystem."""


# Public API re-exports
from apcore_kit import __version__ as __version__
from apcore_kit.cli.approval import (
    ApprovalDeniedError,
    ApprovalTimeoutError,
    CliApprovalHandler,
    check_approval,
)
from apcore_kit.cli.builtin_group import (
    APCLI_SUBCOMMAND_NAMES,
    DEFAULT_BUILTIN_GROUP_NAME,
    RESERVED_GROUP_NAMES,
    ApcliConfig,
    ApcliGroup,
    ApcliGroupError,
    ApcliMode,
)
from apcore_kit.cli.cli import (
    build_module_command,
    collect_input,
    set_all_options_help,
    set_audit_logger,
    set_docs_url,
    set_verbose_help,
    validate_module_id,
)
from apcore_kit.cli.config import (
    DEFAULTS,
    ConfigResolver,
    register_config_namespace,
)
from apcore_kit.cli.discovery import (
    register_describe_command,
    register_exec_command,
    register_list_command,
    register_validate_command,
)
from apcore_kit.cli.exit import (
    ExitHandler,
    exit_with,
    get_exit_handler,
    reset_exit_handler,
    set_exit_handler,
)
from apcore_kit.cli.exit_codes import (
    EXIT_ACL_DENIED,
    EXIT_APPROVAL_DENIED,
    EXIT_APPROVAL_TIMEOUT,
    EXIT_CODES,
    EXIT_CONFIG_BIND_ERROR,
    EXIT_CONFIG_INVALID,
    EXIT_CONFIG_MOUNT_ERROR,
    EXIT_CONFIG_NAMESPACE_DUPLICATE,
    EXIT_CONFIG_NAMESPACE_RESERVED,
    EXIT_CONFIG_NOT_FOUND,
    EXIT_DEPENDENCY_NOT_FOUND,
    EXIT_DEPENDENCY_VERSION_MISMATCH,
    EXIT_ERROR_FORMATTER_DUPLICATE,
    EXIT_INVALID_INPUT,
    EXIT_MODULE_DISABLED,
    EXIT_MODULE_EXECUTE_ERROR,
    EXIT_MODULE_LOAD_ERROR,
    EXIT_MODULE_NOT_FOUND,
    EXIT_MODULE_TIMEOUT,
    EXIT_POLICY_EVALUATION_ERROR,
    EXIT_SCHEMA_CIRCULAR_REF,
    EXIT_SCHEMA_VALIDATION_ERROR,
    EXIT_SIGINT,
    EXIT_SUCCESS,
    exit_code_for_error,
)
from apcore_kit.cli.exposure import ExposureFilter
from apcore_kit.cli.factory import create_cli
from apcore_kit.cli.init_cmd import register_init_command
from apcore_kit.cli.module_errors import ModuleErrorContext
from apcore_kit.cli.output import (
    format_exec_result,
    format_module_detail,
    format_module_list,
    resolve_format,
)
from apcore_kit.cli.ref_resolver import (
    CircularRefError,
    MaxDepthExceededError,
    RefResolverError,
    UnresolvableRefError,
    resolve_refs,
)
from apcore_kit.cli.schema_parser import reconvert_enum_values, schema_to_click_options
from apcore_kit.cli.security.audit import AuditLogger
from apcore_kit.cli.security.auth import AuthenticationError, AuthProvider
from apcore_kit.cli.security.config_encryptor import ConfigDecryptionError, ConfigEncryptor
from apcore_kit.cli.security.sandbox import (
    CliModuleNotFoundError,
    ModuleExecutionError,
    ModuleNotFoundError,
    Sandbox,
    SchemaValidationError,
)
from apcore_kit.cli.shell import configure_man_help, register_completion_command
from apcore_kit.cli.strategy import register_pipeline_command
from apcore_kit.cli.system_cmd import (
    register_config_command,
    register_disable_command,
    register_enable_command,
    register_health_command,
    register_reload_command,
    register_usage_command,
)

# Config Bus namespace registration (apcore >= 0.15.0).
# Side-effect at import time; helper is also exported for explicit re-registration.
register_config_namespace()

__all__ = [
    "__version__",
    # Factory
    "create_cli",
    # FE-13 builtin-group surface
    "ApcliConfig",
    "ApcliGroup",
    "ApcliGroupError",
    "ApcliMode",
    "APCLI_SUBCOMMAND_NAMES",
    "DEFAULT_BUILTIN_GROUP_NAME",
    "RESERVED_GROUP_NAMES",
    # FE-11 approval
    "CliApprovalHandler",
    "check_approval",
    # FE-12 exposure
    "ExposureFilter",
    # Schema / output / ref resolution
    "resolve_refs",
    "schema_to_click_options",
    "reconvert_enum_values",  # parity with TS reconvertEnumValues / Rust reconvert_enum_values
    "format_exec_result",
    "format_module_list",
    "format_module_detail",
    "resolve_format",
    # Config / security
    "ConfigResolver",
    "DEFAULTS",
    "register_config_namespace",
    "AuditLogger",
    "AuthProvider",
    "ConfigEncryptor",
    "Sandbox",
    # Core dispatcher (parity with TS/Rust embedder API).
    "build_module_command",
    "set_exit_handler",
    "get_exit_handler",
    "reset_exit_handler",
    "exit_with",
    "ExitHandler",
    "ModuleErrorContext",
    "collect_input",
    "validate_module_id",
    "set_all_options_help",
    "set_audit_logger",
    "set_verbose_help",  # deprecated alias for set_all_options_help
    "set_docs_url",
    # Per-subcommand registrar factories (parity with TS/Rust embedder API).
    "register_list_command",
    "register_describe_command",
    "register_exec_command",
    "register_validate_command",
    "register_init_command",
    "register_completion_command",
    "configure_man_help",
    "register_health_command",
    "register_usage_command",
    "register_enable_command",
    "register_disable_command",
    "register_reload_command",
    "register_config_command",
    "register_pipeline_command",
    # Error classes
    "ApprovalDeniedError",
    "ApprovalTimeoutError",
    "AuthenticationError",
    "ConfigDecryptionError",
    "ModuleExecutionError",
    "ModuleNotFoundError",
    # Ref-resolver error hierarchy (parity with TS index.ts:82-84).
    "RefResolverError",
    "CircularRefError",
    "MaxDepthExceededError",
    "UnresolvableRefError",
    # Deprecated alias kept for backward compat — prefer ModuleNotFoundError.
    # Will be removed in v0.10.0.
    "CliModuleNotFoundError",
    "SchemaValidationError",
    # Exit codes (parity with TS EXIT_CODES + Rust EXIT_* consts).
    "EXIT_CODES",
    "exit_code_for_error",
    "EXIT_SUCCESS",
    "EXIT_MODULE_EXECUTE_ERROR",
    "EXIT_MODULE_TIMEOUT",
    "EXIT_INVALID_INPUT",
    "EXIT_MODULE_NOT_FOUND",
    "EXIT_MODULE_LOAD_ERROR",
    "EXIT_MODULE_DISABLED",
    "EXIT_DEPENDENCY_NOT_FOUND",
    "EXIT_DEPENDENCY_VERSION_MISMATCH",
    "EXIT_SCHEMA_VALIDATION_ERROR",
    "EXIT_APPROVAL_DENIED",
    "EXIT_APPROVAL_TIMEOUT",
    "EXIT_CONFIG_NOT_FOUND",
    "EXIT_CONFIG_INVALID",
    "EXIT_SCHEMA_CIRCULAR_REF",
    "EXIT_CONFIG_BIND_ERROR",
    "EXIT_CONFIG_MOUNT_ERROR",
    "EXIT_ERROR_FORMATTER_DUPLICATE",
    "EXIT_POLICY_EVALUATION_ERROR",
    "EXIT_ACL_DENIED",
    "EXIT_CONFIG_NAMESPACE_RESERVED",
    "EXIT_CONFIG_NAMESPACE_DUPLICATE",
    "EXIT_SIGINT",
]
