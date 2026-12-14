/**
 * APCore Kit `config` layer: Config Bus and Official ACL Authorizer.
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
export type { ConfigLoadOptions } from "./config.js";

export { ACL, ACLAuthorizer } from "./acl.js";
export type { ACLDecision, ACLEffect, ACLOptions, ACLRule, ACLVisibilityResult } from "./acl.js";
export { AUDIT_EVENT_NAME } from "./acl-audit.js";
export type { AuditEntry, AuditLogger } from "./acl-audit.js";
export type { ACLConditionHandler, GovernanceProjection } from "./acl-handlers.js";

export { compileExecutorSettings } from "./executor-settings.js";
