"""apcore-toolkit — Shared scanner, schema extraction, and output toolkit.

Public API re-exports for convenient access to core types and utilities.
"""


from apcore_kit import __version__ as __version__
from apcore_kit.toolkit.ai_enhancer import AIEnhancer, Enhancer
from apcore_kit.toolkit.auth import (
    AuthError,
    AuthorizationDeniedError,
    AuthorizationExpiredError,
    AuthorizationProtocolError,
    CredentialPermissionError,
    DeviceAuthClient,
    DeviceAuthConfig,
    DeviceAuthError,
    DeviceCodeGrant,
    DiscoveryError,
    FileTokenStore,
    Grant,
    NoCredentialError,
    RefreshFailedError,
    TokenSet,
    TokenStore,
)
from apcore_kit.toolkit.binding_loader import BindingLoader, BindingLoadError
from apcore_kit.toolkit.conformance import assert_annotations_preserved
from apcore_kit.toolkit.discovery import (
    DefaultDiscoverer,
    DiscoveredModule,
    FilesystemDiscoverer,
    ModuleLoader,
    create_discovery_registry,
    load_id_map,
    load_module_from_file,
    scan_extensions,
    scan_multi_root,
)
from apcore_kit.toolkit.display import DisplayResolver
from apcore_kit.toolkit.errors import (
    TOOLKIT_ERROR_CODES,
    TOOLKIT_ERROR_RECOVERY_METADATA,
    BindingCallableNotFoundError,
    BindingFileInvalidError,
    BindingInvalidTargetError,
    BindingModuleNotFoundError,
    BindingNotCallableError,
    BindingSchemaInferenceFailedError,
    BindingSchemaModeConflictError,
    BindingStrictSchemaIncompatibleError,
    register_toolkit_error_codes,
)
from apcore_kit.toolkit.exact_probe import verify_exact_numbers_runtime
from apcore_kit.toolkit.skill_sync import SkillSync, SkillSyncError, SyncTarget
from apcore_kit.toolkit.remote_routing import RemoteCallError, RemoteRouteError, RemoteRouteResult, route_remote
from apcore_kit.toolkit.openai_strict import (
    SUPPORTED_FORMATS,
    UNSUPPORTED_KEYWORDS,
    assert_openai_strict_compatible,
    detect_openai_strict_incompatibilities,
)
from apcore_kit.toolkit.schema_loader import (
    FileRefResolver,
    SchemaLoader,
    load_metadata_file,
)
from apcore_kit.toolkit.formatting import (
    format_csv,
    format_jsonl,
    format_module,
    format_modules,
    format_schema,
    to_markdown,
)
from apcore_kit.toolkit.openapi import (
    deep_resolve_refs,
    extract_input_schema,
    extract_output_schema,
    resolve_ref,
    resolve_schema,
)
from apcore_kit.toolkit.output import get_writer
from apcore_kit.toolkit.output.errors import InvalidFormatError, WriteError
from apcore_kit.toolkit.output.python_writer import PythonWriter
from apcore_kit.toolkit.output.http_proxy_writer import HTTPProxyRegistryWriter, proxy_uses_json_body, read_proxy_route
from apcore_kit.toolkit.output.registry_writer import RegistryWriter
from apcore_kit.toolkit.output.types import Verifier, VerifyResult, WriteResult
from apcore_kit.toolkit.output.verifiers import (
    JSONVerifier,
    MagicBytesVerifier,
    RegistryVerifier,
    SyntaxVerifier,
    YAMLVerifier,
    run_verifier_chain,
)
from apcore_kit.toolkit.output.yaml_writer import YAMLWriter
from apcore_kit.toolkit.openapi_scanner import (
    OpenAPIScanner,
    derive_module_id,
    legality_warning,
    load_spec,
    normalize_module_id,
)
from apcore_kit.toolkit.openapi_parameters import OpenApiParameterProblem, OpenApiProxyInputs
from apcore_kit.toolkit.openapi_proxy import (
    EffectiveProxyHazard,
    detect_effective_proxy_hazards,
    validate_effective_proxy_modules,
)
from apcore_kit.toolkit.prometheus_server import create_prometheus_server
from apcore_kit.toolkit.tui_view_model import (
    Cell,
    Column,
    Filter,
    Group,
    Row,
    Sort,
    ToneRule,
    TonePalette,
    TuiViewModel,
    format_view_model,
    modules_to_view_model,
)
from apcore_kit.toolkit.pydantic_utils import flatten_pydantic_params, resolve_target
from apcore_kit.toolkit.resolve_target import resolve_formatter_target
from apcore_kit.toolkit.convention_scanner import ConventionScanner
from apcore_kit.toolkit.http_verb_map import (
    SCANNER_VERB_MAP,
    extract_path_param_names,
    generate_suggested_alias,
    has_path_params,
    resolve_http_verb,
    substitute_path_params,
)
from apcore_kit.toolkit.scanner import (
    BaseScanner,
    deduplicate_ids,
    filter_modules,
    infer_annotations_from_method,
)
from apcore_kit.toolkit.schema_utils import enrich_schema_descriptions
from apcore_kit.toolkit.serializers import annotations_to_dict, module_to_dict, modules_to_dicts
from apcore_kit.toolkit.types import ScannedModule, clone_module, create_scanned_module

__all__ = [
    "SkillSync",
    "SkillSyncError",
    "SyncTarget",
    "RemoteCallError",
    "RemoteRouteError",
    "RemoteRouteResult",
    "route_remote",
    "AIEnhancer",
    "AuthError",
    "AuthorizationDeniedError",
    "AuthorizationExpiredError",
    "AuthorizationProtocolError",
    "BindingCallableNotFoundError",
    "BindingFileInvalidError",
    "BindingInvalidTargetError",
    "BindingLoadError",
    "BindingLoader",
    "BindingModuleNotFoundError",
    "BindingNotCallableError",
    "BindingSchemaInferenceFailedError",
    "BindingSchemaModeConflictError",
    "BindingStrictSchemaIncompatibleError",
    "FileRefResolver",
    "FilesystemDiscoverer",
    "DefaultDiscoverer",
    "DiscoveredModule",
    "ModuleLoader",
    "create_discovery_registry",
    "load_module_from_file",
    "SUPPORTED_FORMATS",
    "SchemaLoader",
    "TOOLKIT_ERROR_CODES",
    "TOOLKIT_ERROR_RECOVERY_METADATA",
    "UNSUPPORTED_KEYWORDS",
    "assert_annotations_preserved",
    "assert_openai_strict_compatible",
    "detect_openai_strict_incompatibilities",
    "load_id_map",
    "load_metadata_file",
    "register_toolkit_error_codes",
    "scan_extensions",
    "scan_multi_root",
    "Cell",
    "Column",
    "DisplayResolver",
    "BaseScanner",
    "ConventionScanner",
    "CredentialPermissionError",
    "DeviceAuthClient",
    "DeviceAuthConfig",
    "DeviceAuthError",
    "DeviceCodeGrant",
    "DiscoveryError",
    "FileTokenStore",
    "Filter",
    "Grant",
    "Group",
    "HTTPProxyRegistryWriter",
    "EffectiveProxyHazard",
    "detect_effective_proxy_hazards",
    "validate_effective_proxy_modules",
    "Enhancer",
    "InvalidFormatError",
    "JSONVerifier",
    "MagicBytesVerifier",
    "NoCredentialError",
    "OpenAPIScanner",
    "OpenApiParameterProblem",
    "OpenApiProxyInputs",
    "PythonWriter",
    "RefreshFailedError",
    "RegistryVerifier",
    "RegistryWriter",
    "Row",
    "SCANNER_VERB_MAP",
    "ScannedModule",
    "Sort",
    "SyntaxVerifier",
    "TokenSet",
    "TokenStore",
    "ToneRule",
    "TonePalette",
    "TuiViewModel",
    "Verifier",
    "VerifyResult",
    "WriteError",
    "WriteResult",
    "YAMLVerifier",
    "YAMLWriter",
    "annotations_to_dict",
    "clone_module",
    "create_prometheus_server",
    "create_scanned_module",
    "deduplicate_ids",
    "deep_resolve_refs",
    "derive_module_id",
    "enrich_schema_descriptions",
    "extract_input_schema",
    "extract_output_schema",
    "extract_path_param_names",
    "filter_modules",
    "flatten_pydantic_params",
    "format_csv",
    "format_jsonl",
    "format_module",
    "format_modules",
    "format_schema",
    "format_view_model",
    "generate_suggested_alias",
    "get_writer",
    "has_path_params",
    "infer_annotations_from_method",
    "legality_warning",
    "load_spec",
    "module_to_dict",
    "modules_to_dicts",
    "modules_to_view_model",
    "normalize_module_id",
    "proxy_uses_json_body",
    "read_proxy_route",
    "resolve_http_verb",
    "resolve_ref",
    "resolve_schema",
    "resolve_target",
    "resolve_formatter_target",
    "run_verifier_chain",
    "substitute_path_params",
    "to_markdown",
    "verify_exact_numbers_runtime",
]
