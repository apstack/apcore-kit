"""APCore Kit `ops` layer: in-memory system modules, metrics/Prometheus exporter,
structured ContextLogger, and UsageExporter.

Depends on `apcore` (Core) + optionally `config` / `runtime` — zero `toolkit`,
`packs`, `app`, or caller surface imports, and zero disk overrides.
"""

from __future__ import annotations

from apcore_kit._governed_audit import GovernedAuditLog
from apcore_kit.ops.audit import AuditEntry, AuditStore, InMemoryAuditStore
from apcore_kit.ops.errors import (
    OPS_ERROR_CODES,
    OPS_ERROR_RECOVERY_METADATA,
    ConfigKeyRestrictedError,
    SysModuleRegistrationError,
    SysModulesDisabledError,
    register_ops_error_codes,
)
from apcore_kit.ops.identity import audit_payload_extras, extract_caller_id, extract_identity_dict
from apcore_kit.ops.logging import (
    DEFAULT_SENSITIVE_KEYS,
    compile_context_log_redaction,
    ContextLogger,
    ObsLoggingMiddleware,
    RedactionConfig,
)
from apcore_kit.ops.metrics import (
    MetricsCollector,
    MetricsMiddleware,
    render_prometheus_metrics,
)
from apcore_kit.ops.sys_modules import (
    HealthModule,
    HealthSummaryModule,
    ManifestFullModule,
    ManifestModule,
    ManifestSearchModule,
    ReloadModule,
    register_ops_modules,
    register_sys_modules,
)
from apcore_kit.ops.toggle import (
    ToggleFeatureModule,
    ToggleState,
    check_module_disabled,
    is_module_disabled,
)
from apcore_kit.ops.usage_collector import UsageCollector, UsageMiddleware
from apcore_kit.ops.usage_modules import UsageModule, UsageSummaryModule
from apcore_kit.ops.update_config import (
    RESTRICTED_CONFIG_PREFIXES,
    UpdateConfigModule,
    is_restricted_config_key,
)
from apcore_kit.ops.usage_exporter import (
    NoopUsageExporter,
    PeriodicUsageExporter,
    UsageExporter,
)

__all__ = [
    "AuditEntry",
    "AuditStore",
    "ConfigKeyRestrictedError",
    "compile_context_log_redaction",
    "ContextLogger",
    "DEFAULT_SENSITIVE_KEYS",
    "GovernedAuditLog",
    "HealthModule",
    "HealthSummaryModule",
    "InMemoryAuditStore",
    "ManifestFullModule",
    "ManifestModule",
    "ManifestSearchModule",
    "MetricsCollector",
    "MetricsMiddleware",
    "NoopUsageExporter",
    "OPS_ERROR_CODES",
    "OPS_ERROR_RECOVERY_METADATA",
    "ObsLoggingMiddleware",
    "PeriodicUsageExporter",
    "RESTRICTED_CONFIG_PREFIXES",
    "RedactionConfig",
    "ReloadModule",
    "SysModuleRegistrationError",
    "SysModulesDisabledError",
    "ToggleFeatureModule",
    "ToggleState",
    "UpdateConfigModule",
    "UsageCollector",
    "UsageExporter",
    "UsageMiddleware",
    "UsageModule",
    "UsageSummaryModule",
    "audit_payload_extras",
    "check_module_disabled",
    "extract_caller_id",
    "extract_identity_dict",
    "is_module_disabled",
    "is_restricted_config_key",
    "register_ops_error_codes",
    "register_ops_modules",
    "register_sys_modules",
    "render_prometheus_metrics",
]
