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

export { Config } from "./config.js";
export type { ConfigLoadOptions } from "./config.js";

export { ACL, ACLAuthorizer } from "./acl.js";
export type { ACLDecision, ACLEffect, ACLOptions, ACLRule, ACLVisibilityResult } from "./acl.js";

export {
  PROTECTED_PEP_STEPS,
  buildStrategyFromConfig,
  compilePipelineConfig,
  registerStepType,
  registeredStepTypes,
  unregisterStepType,
} from "./pipeline.js";
export type {
  PipelineCompileOptions,
  PipelineCompileResult,
  PipelineConfigInput,
  StepFactory,
} from "./pipeline.js";

export { MiddlewareFactoryRegistry } from "./middleware-registry.js";
export type { MiddlewareConfigEntry, MiddlewareFactory } from "./middleware-registry.js";
