/**
 * APCore Kit `ops` layer: pure in-memory system modules, metrics/Prometheus
 * renderer, structured ContextLogger, and UsageExporter.
 *
 * Depends on `apcore-js` (Core) + optional `config` / `runtime` — zero `toolkit`,
 * `packs`, `app`, or caller surface imports, and zero disk overrides.
 */

export {
  ConfigKeyRestrictedError,
  OPS_ERROR_CODES,
  OPS_ERROR_RECOVERY_METADATA,
  SysModuleRegistrationError,
  SysModulesDisabledError,
  registerOpsErrorCodes,
} from "./errors.js";

export { InMemoryAuditStore } from "./audit.js";
export type { AuditEntry, AuditQueryFilter, AuditStore } from "./audit.js";

export { auditPayloadExtras, extractCallerId, extractIdentityDict } from "./identity.js";

export {
  ToggleFeatureModule,
  ToggleState,
  checkModuleDisabled,
  isModuleDisabled,
} from "./toggle.js";
export type { OpsEventEmitterLike, ToggleFeatureModuleOptions } from "./toggle.js";

export {
  RESTRICTED_CONFIG_PREFIXES,
  UpdateConfigModule,
  isRestrictedConfigKey,
} from "./update-config.js";
export type { ConfigStoreLike, UpdateConfigModuleOptions } from "./update-config.js";

export { PlatformNotifyMiddleware } from "./platform-notify.js";
export { MetricsCollector, MetricsMiddleware, renderPrometheusMetrics } from "./metrics.js";
export type { UsagePrometheusSource } from "./metrics.js";

export {
  ContextLogger,
  DEFAULT_SENSITIVE_KEYS,
  ObsLoggingMiddleware,
  PROTECTED_LOG_FIELDS,
  RedactionConfig,
} from "./logging.js";
export type { ContextLoggerOptions, LogLevel, LogSink, ObsLoggingMiddlewareOptions, RedactionConfigOptions } from "./logging.js";

export { UsageCollector, UsageMiddleware } from "./usage.js";
export type {
  CallerUsageSummary,
  HourlyBucket,
  ModuleUsageDetail,
  ModuleUsageSummary,
  UsageCollectorOptions,
  UsageRecord,
} from "./usage.js";
export { UsageModule, UsageSummaryModule } from "./usage-modules.js";
export { NoopUsageExporter, PeriodicUsageExporter } from "./usage-exporter.js";
export type { PeriodicUsageExporterOptions, UsageExporter } from "./usage-exporter.js";

export {
  HealthModule,
  HealthSummaryModule,
  ManifestFullModule,
  ManifestModule,
  ManifestSearchModule,
  ReloadModule,
  registerOpsModules,
  registerSysModules,
  registerSysModulesSync,
} from "./sys-modules.js";
export type { RegisterSysModulesOptions, ReloaderLike } from "./sys-modules.js";
