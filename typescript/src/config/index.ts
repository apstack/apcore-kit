/**
 * APCore Kit `config` layer: Config Bus, Official ACL Authorizer, typed `mcp.pipeline`
 * compiler, and host-supplied `MiddlewareFactoryRegistry`.
 *
 * Depends strictly on `apcore-js` (Core) — zero `runtime`, `ops`, `toolkit`, `packs`,
 * `app`, or caller surface imports.
 */

export {
  CONFIG_ERROR_CODES,
  CONFIG_ERROR_RECOVERY_METADATA,
  PipelineConfigurationError,
  StrategyNotFoundError,
  registerConfigErrorCodes,
} from "./errors.js";
export { ACLRuleError } from "./errors.js";

export { Config } from "./config.js";
export { Config as LegacyConfig } from "./legacy-config.js";
export type { ConfigLoadOptions } from "./config.js";

export { ACL, ACLAuthorizer } from "./acl.js";
export type { ACLDecision, ACLEffect, ACLOptions, ACLRule, ACLVisibilityResult } from "./acl.js";
export { AUDIT_EVENT_NAME } from "./acl-audit.js";
export type { AuditEntry, AuditLogger } from "./acl-audit.js";
export type { ACLConditionHandler, GovernanceProjection } from "./acl-handlers.js";

export {
  PROTECTED_PEP_STEPS,
  buildStrategyFromConfig,
  compilePipelineConfig,
} from "./pipeline.js";
export type {
  PipelineCompileOptions,
  PipelineCompileResult,
  PipelineConfigInput,
} from "./pipeline.js";

export { buildStrategyFromConfigAsync } from "./pipeline-steps.js";
export { registerStepType, registeredStepTypes, unregisterStepType } from "./step-type-registry.js";
export type { StepFactory } from "./step-type-registry.js";

export { MiddlewareFactoryRegistry } from "./middleware-registry.js";
export type { MiddlewareConfigEntry, MiddlewareFactory } from "./middleware-registry.js";

export { compileExecutorSettings } from "./executor-settings.js";
