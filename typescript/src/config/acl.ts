/**
 * Official ACL Rule Engine & unified two-phase Core Authorizer adapter for `apcore-kit/config`.
 *
 * Enforces canonical argument predicates (`has_key`, `has_all_keys`, `has_none_of`, plus
 * `allowed_keys`/`denied_keys`), delegation scope ceilings (`scopes`), `roles`, `identity_types`,
 * `max_call_depth`, `$or`, `$not`, and three-valued fail-closed Kleene evaluation.
 */

import fs from "node:fs";
import path from "node:path";
import yaml from "js-yaml";
import {
  ACLRuleError,
  matchPattern,
  type AuthorizationDecision,
  type AuthorizationRequest,
  type Authorizer,
  type AuthorizerVisibilityDecision,
  type Context,
  type Identity,
  type ModuleDescriptor,
} from "apcore-js";

export type ACLEffect = "allow" | "deny";

export interface ACLRule {
  readonly callers: readonly string[];
  readonly targets: readonly string[];
  readonly effect: ACLEffect;
  readonly conditions?: Readonly<Record<string, unknown>>;
  readonly approval?: "required" | "not_required" | "none";
  readonly description?: string;
}

export interface ACLOptions {
  rules?: readonly ACLRule[];
  defaultEffect?: ACLEffect;
}

export interface ACLDecision {
  readonly access: ACLEffect;
  readonly approvalRequired: boolean;
  readonly matchedRuleIndex: number | null;
  readonly reason: string;
}

export interface ACLRuleFinding {
  readonly ruleIndex: number;
  readonly conditionPath: string;
  readonly conditionKey: string | null;
  readonly effect: string;
  readonly syncResolvable: boolean;
  readonly asyncResolvable: boolean;
}

export interface ACLVisibilityResult {
  readonly visible: boolean;
  readonly approvalRequired: boolean;
  readonly approvalConditional: boolean;
}

const VALID_ARGUMENT_PREDICATES = new Set([
  "has_key",
  "has_all_keys",
  "has_none_of",
  "allowed_keys",
  "denied_keys",
]);

function patternArrayShape(patterns: readonly string[]): string | null {
  if (patterns.length === 0) return "the array is empty";
  const emptyIndex = patterns.indexOf("");
  if (emptyIndex !== -1) return `element ${emptyIndex} is the empty string`;
  const operators = new Set(["$or", "$not"]);
  const strayIndex = patterns.findIndex((p, i) => i > 0 && operators.has(p));
  if (strayIndex !== -1) return `'${patterns[strayIndex]}' appears at index ${strayIndex}`;
  const first = patterns[0];
  if (first === "$or" && patterns.length < 2) return "'$or' at index 0 must be followed by at least one pattern";
  if (first === "$not" && patterns.length !== 2) return "'$not' at index 0 takes exactly one operand";
  return null;
}

function normalizeInputs(options: unknown): Record<string, unknown> | null {
  if (!options || typeof options !== "object") return null;
  const record = options as Record<string, unknown>;
  const candidate = "arguments" in record ? record["arguments"] : record;
  if (!candidate || typeof candidate !== "object") return null;
  const keys = (candidate as { keys?: unknown }).keys;
  if (keys instanceof Set) {
    return Object.fromEntries([...keys].map((key) => [String(key), true]));
  }
  if (Array.isArray(keys)) {
    return Object.fromEntries(keys.map((key) => [String(key), true]));
  }
  return candidate as Record<string, unknown>;
}

function hasArgumentConditions(conditions: unknown): boolean {
  if (!conditions || typeof conditions !== "object" || Array.isArray(conditions)) {
    return false;
  }
  const rec = conditions as Record<string, unknown>;
  if ("arguments" in rec) return true;
  if ("$not" in rec && hasArgumentConditions(rec.$not)) return true;
  for (const key of ["$or", "$and"]) {
    const arr = rec[key];
    if (Array.isArray(arr) && arr.some((item) => hasArgumentConditions(item))) {
      return true;
    }
  }
  return false;
}

/** Compute effective scopes across an identity and its delegation chain (intersection ceiling). */
function effectiveIdentityScopes(identity: Identity | null | undefined): ReadonlySet<string> | null {
  if (!identity) return null;
  const rawScopes = (identity as unknown as { scopes?: readonly string[] | null }).scopes;
  const parent = (identity as unknown as { onBehalfOf?: Identity | null }).onBehalfOf;
  const ownSet = Array.isArray(rawScopes) ? new Set(rawScopes) : null;
  if (!parent) return ownSet;
  const parentSet = effectiveIdentityScopes(parent);
  if (ownSet && parentSet) {
    return new Set([...ownSet].filter((s) => parentSet.has(s)));
  }
  return ownSet ?? parentSet;
}

function evaluateArgumentsSpec(
  expected: unknown,
  inputs: Record<string, unknown> | null | undefined,
): "match" | "no_match" | "unevaluable" {
  if (!expected || typeof expected !== "object" || Array.isArray(expected)) {
    return "unevaluable";
  }
  const entries = Object.entries(expected as Record<string, unknown>);
  if (entries.length === 0) return "unevaluable";
  for (const [pred, val] of entries) {
    if (!VALID_ARGUMENT_PREDICATES.has(pred)) return "unevaluable";
    if (!Array.isArray(val) || val.length === 0 || !val.every((v) => typeof v === "string" && v.length > 0)) {
      return "unevaluable";
    }
  }
  if (!inputs) return "unevaluable";
  const present = new Set(Object.keys(inputs));

  for (const [pred, val] of entries) {
    const names = val as string[];
    let ok = false;
    if (pred === "has_key") {
      ok = names.some((n) => present.has(n));
    } else if (pred === "has_all_keys") {
      ok = names.every((n) => present.has(n));
    } else if (pred === "has_none_of") {
      ok = !names.some((n) => present.has(n));
    } else if (pred === "allowed_keys") {
      const allowed = new Set(names);
      ok = [...present].every((k) => allowed.has(k));
    } else if (pred === "denied_keys") {
      const denied = new Set(names);
      ok = ![...present].some((k) => denied.has(k));
    }
    if (!ok) return "no_match";
  }
  return "match";
}

interface ConditionHandler {
  evaluate: (expected: unknown, context?: Context | null) => boolean | Promise<boolean>;
}

const SYNC_CONDITION_HANDLERS = new Map<string, ConditionHandler>();
const ASYNC_CONDITION_HANDLERS = new Map<string, ConditionHandler>();

const KNOWN_CONDITION_KEYS = new Set([
  "$and",
  "$or",
  "$not",
  "roles",
  "identity_types",
  "scopes",
  "max_call_depth",
  "attrs",
  "arguments",
]);

const KNOWN_ARG_KEYS = new Set(["has_key", "has_all_keys", "has_none_of", "allowed_keys", "denied_keys"]);

function precheckArgumentsSpec(spec: unknown): boolean {
  if (!spec || typeof spec !== "object" || Array.isArray(spec)) return false;
  const obj = spec as Record<string, unknown>;
  const keys = Object.keys(obj);
  if (keys.length === 0) return false;
  for (const k of keys) {
    if (!KNOWN_ARG_KEYS.has(k)) return false;
    const v = obj[k];
    if (!Array.isArray(v)) return false;
    if ((k === "has_key" || k === "has_all_keys" || k === "has_none_of") && v.length === 0) return false;
    if (!v.every((item) => typeof item === "string" && item.length > 0)) return false;
  }
  return true;
}

/** Whole-tree structural precheck (PROTOCOL_SPEC §6.1.4) run BEFORE any short-circuiting. */
function precheckConditionTree(conditions: unknown): boolean {
  if (!conditions || typeof conditions !== "object" || Array.isArray(conditions)) return false;
  const obj = conditions as Record<string, unknown>;
  for (const [k, v] of Object.entries(obj)) {
    if (!KNOWN_CONDITION_KEYS.has(k)) continue;
    if (k === "$and" || k === "$or") {
      if (!Array.isArray(v) || v.length === 0) return false;
      if (!v.every((branch) => precheckConditionTree(branch))) return false;
    } else if (k === "$not") {
      if (!precheckConditionTree(v)) return false;
    } else if (k === "roles" || k === "identity_types" || k === "scopes") {
      if (!Array.isArray(v) || !v.every((item) => typeof item === "string" && item.length > 0)) return false;
    } else if (k === "max_call_depth") {
      if (typeof v !== "number" || !Number.isInteger(v) || v < 0) return false;
    } else if (k === "attrs") {
      if (!v || typeof v !== "object" || Array.isArray(v)) return false;
    } else if (k === "arguments") {
      if (!precheckArgumentsSpec(v)) return false;
    }
  }
  return true;
}

function evaluateCondition(
  conditions: Readonly<Record<string, unknown>>,
  context: Context | null | undefined,
  inputs: Record<string, unknown> | null | undefined,
): "match" | "no_match" | "unevaluable" {
  if (!precheckConditionTree(conditions)) return "unevaluable";
  for (const [key, expected] of Object.entries(conditions)) {
    if (key === "roles") {
      if (!Array.isArray(expected)) return "unevaluable";
      const roles = context?.identity?.roles ?? [];
      const ok = expected.some((r) => typeof r === "string" && roles.includes(r));
      if (!ok) return "no_match";
    } else if (key === "identity_types") {
      if (!Array.isArray(expected)) return "unevaluable";
      const idType = context?.identity?.type;
      if (!idType || !expected.includes(idType)) return "no_match";
    } else if (key === "scopes") {
      if (!Array.isArray(expected) || !expected.every((s) => typeof s === "string" && s.length > 0)) {
        return "unevaluable";
      }
      const effScopes = effectiveIdentityScopes(context?.identity);
      if (!effScopes) return "no_match";
      if (!expected.every((req) => effScopes.has(req))) return "no_match";
    } else if (key === "max_call_depth") {
      if (typeof expected !== "number" || !Number.isInteger(expected) || expected < 0) {
        return "unevaluable";
      }
      const depth = context?.callChain?.length ?? 0;
      if (depth > expected) return "no_match";
    } else if (key === "arguments") {
      const res = evaluateArgumentsSpec(expected, inputs);
      if (res !== "match") return res;
    } else if (key === "$not") {
      if (!expected || typeof expected !== "object" || Array.isArray(expected)) return "unevaluable";
      const sub = evaluateCondition(expected as Record<string, unknown>, context, inputs);
      if (sub === "unevaluable") return "unevaluable";
      if (sub === "match") return "no_match";
    } else if (key === "$or") {
      if (!Array.isArray(expected) || expected.length === 0) return "unevaluable";
      let anyMatch = false;
      let anyUnevaluable = false;
      for (const branch of expected) {
        if (!branch || typeof branch !== "object" || Array.isArray(branch)) return "unevaluable";
        const res = evaluateCondition(branch as Record<string, unknown>, context, inputs);
        if (res === "match") {
          anyMatch = true;
          break;
        }
        if (res === "unevaluable") anyUnevaluable = true;
      }
      if (!anyMatch) return anyUnevaluable ? "unevaluable" : "no_match";
    } else {
      const handler = SYNC_CONDITION_HANDLERS.get(key);
      if (!handler) return "unevaluable";
      try {
        return handler.evaluate(expected, context) ? "match" : "no_match";
      } catch {
        return "unevaluable";
      }
    }
  }
  return "match";
}

function stripArgumentConditions(
  conditions: Readonly<Record<string, unknown>>,
): Readonly<Record<string, unknown>> | null {
  const rest: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(conditions)) {
    if (k === "arguments") continue;
    if (k === "$and" && Array.isArray(v)) {
      const cleaned = v
        .map((item) =>
          item && typeof item === "object" && !Array.isArray(item)
            ? stripArgumentConditions(item as Record<string, unknown>)
            : null,
        )
        .filter((x): x is Record<string, unknown> => x !== null);
      if (cleaned.length > 0) rest[k] = cleaned;
    } else if (k === "$or" && Array.isArray(v)) {
      // If any `$or` branch is purely argument-scoped, Phase 2 could satisfy it — defer whole `$or`.
      const cleaned: Record<string, unknown>[] = [];
      let anyArgOnly = false;
      for (const item of v) {
        if (!item || typeof item !== "object" || Array.isArray(item)) {
          anyArgOnly = true;
          break;
        }
        const stripped = stripArgumentConditions(item as Record<string, unknown>);
        if (stripped === null) {
          anyArgOnly = true;
          break;
        }
        cleaned.push(stripped);
      }
      if (!anyArgOnly && cleaned.length > 0) rest[k] = cleaned;
    } else if (k === "$not" && v && typeof v === "object" && !Array.isArray(v)) {
      if (hasArgumentConditions(v as Record<string, unknown>)) continue;
      rest[k] = v;
    } else {
      rest[k] = v;
    }
  }
  return Object.keys(rest).length > 0 ? rest : null;
}

function isScopeEnabledIdentity(context?: Context | null): boolean {
  return context?.identity?.scopes !== undefined;
}

function hasNonEmptyTopLevelScopes(conditions?: Readonly<Record<string, unknown>> | null): boolean {
  if (!conditions || typeof conditions !== "object") return false;
  const scopes = conditions.scopes;
  return Array.isArray(scopes) && scopes.length > 0 && scopes.every((s) => typeof s === "string" && s.length > 0);
}

function matchPatternList(patterns: readonly string[], candidate: string): boolean {
  if (patterns.length === 0) return false;
  if (patterns[0] === "$not") {
    return !patterns.slice(1).some((pat) => matchPattern(pat, candidate));
  }
  let positiveMatched = false;
  for (const pat of patterns) {
    if (pat.startsWith("!")) {
      if (matchPattern(pat.slice(1), candidate)) return false;
    } else if (matchPattern(pat, candidate)) {
      positiveMatched = true;
    }
  }
  return positiveMatched;
}

export class ACL {
  rules: readonly ACLRule[];
  defaultEffect: ACLEffect;
  private _yamlPath: string | null = null;
  private _auditLogger: unknown = null;

  /** Register a synchronous custom condition handler. */
  static registerCondition(name: string, handler: ConditionHandler): void {
    SYNC_CONDITION_HANDLERS.set(name, handler);
  }

  /** Register an asynchronous custom condition handler. */
  static registerAsyncCondition(name: string, handler: ConditionHandler): void {
    ASYNC_CONDITION_HANDLERS.set(name, handler);
  }

  constructor(options: ACLOptions = {}) {
    const defaultEffect = options.defaultEffect ?? "deny";
    if (defaultEffect !== "allow" && defaultEffect !== "deny") {
      throw new ACLRuleError(`Invalid ACL defaultEffect: '${String(defaultEffect)}'`);
    }
    const rules = options.rules ?? [];
    for (let i = 0; i < rules.length; i++) {
      const rule = rules[i]!;
      if (rule.effect !== "allow" && rule.effect !== "deny") {
        throw new ACLRuleError(`Invalid ACL rule[${i}].effect: '${String(rule.effect)}'`);
      }
      if (!Array.isArray(rule.callers) || !rule.callers.every((p) => typeof p === "string")) {
        throw new ACLRuleError(`ACL rule[${i}] must specify at least one valid string caller pattern`);
      }
      if (!Array.isArray(rule.targets) || !rule.targets.every((p) => typeof p === "string")) {
        throw new ACLRuleError(`ACL rule[${i}] must specify at least one valid string target pattern`);
      }
      const callerShape = patternArrayShape(rule.callers);
      if (callerShape) {
        throw new ACLRuleError(`Rule ${i} 'callers' has an illegal pattern-array shape: ${callerShape}`);
      }
      const targetShape = patternArrayShape(rule.targets);
      if (targetShape) {
        throw new ACLRuleError(`Rule ${i} 'targets' has an illegal pattern-array shape: ${targetShape}`);
      }
      if (rule.effect === "deny" && rule.approval === "required") {
        throw new ACLRuleError(`ACL rule[${i}] cannot set approval='required' with effect='deny'`);
      }
    }
    this.rules = Object.freeze([...rules]);
    this.defaultEffect = defaultEffect;
  }

  /** Load an ACL YAML file (official rule-engine schema, `$id` preserved). */
  static load(yamlPath: string, auditLogger?: unknown): ACL {
    if (!fs.existsSync(yamlPath)) {
      throw new ACLRuleError(`ACL file not found: ${yamlPath}`);
    }
    let raw: unknown;
    try {
      raw = yaml.load(fs.readFileSync(yamlPath, "utf8"));
    } catch (exc) {
      throw new ACLRuleError(`Invalid YAML in ${yamlPath}: ${String(exc)}`);
    }
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new ACLRuleError(`ACL config must be a mapping, got ${typeof raw}`);
    }
    const doc = raw as Record<string, unknown>;
    const defaultEffect = (doc["default_effect"] ?? "deny") as unknown;
    if (defaultEffect !== "allow" && defaultEffect !== "deny") {
      throw new ACLRuleError(
        `Invalid ACL default_effect: '${String(defaultEffect)}' (expected 'allow' or 'deny')`,
      );
    }
    if (!("rules" in doc)) {
      throw new ACLRuleError("ACL config missing required 'rules' key");
    }
    if (!Array.isArray(doc["rules"])) {
      throw new ACLRuleError(`'rules' must be a list, got ${typeof doc["rules"]}`);
    }
    const known = new Set(["callers", "targets", "effect", "conditions", "approval", "description"]);
    const rules: ACLRule[] = doc["rules"].map((entry, index) => {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw new ACLRuleError(`ACL rule[${index}] must be a mapping`);
      }
      const rule = entry as Record<string, unknown>;
      const unknown = Object.keys(rule).filter((key) => !known.has(key)).sort();
      if (unknown.length > 0) {
        throw new ACLRuleError(`Rule ${index} carries '${unknown[0]}'`);
      }
      if (!Array.isArray(rule["callers"])) {
        throw new ACLRuleError(`ACL rule[${index}] must specify a 'callers' list`);
      }
      if (!Array.isArray(rule["targets"])) {
        throw new ACLRuleError(`ACL rule[${index}] must specify a 'targets' list`);
      }
      const callerShape = patternArrayShape(rule["callers"] as string[]);
      if (callerShape) {
        throw new ACLRuleError(`Rule ${index} 'callers' has an illegal pattern-array shape: ${callerShape}`);
      }
      const targetShape = patternArrayShape(rule["targets"] as string[]);
      if (targetShape) {
        throw new ACLRuleError(`Rule ${index} 'targets' has an illegal pattern-array shape: ${targetShape}`);
      }
      const effect = rule["effect"];
      if (effect !== "allow" && effect !== "deny") {
        throw new ACLRuleError(`Rule ${index} has invalid effect '${String(effect)}'`);
      }
      const approval = rule["approval"];
      if (
        approval !== undefined &&
        approval !== "required" &&
        approval !== "not_required" &&
        approval !== "none"
      ) {
        throw new ACLRuleError(`ACL rule[${index}] has invalid approval: '${String(approval)}'`);
      }
      if (rule["conditions"] !== undefined && (typeof rule["conditions"] !== "object" || Array.isArray(rule["conditions"]))) {
        throw new ACLRuleError(`ACL rule[${index}] 'conditions' must be a mapping`);
      }
      return {
        callers: rule["callers"] as string[],
        targets: rule["targets"] as string[],
        effect: effect as ACLEffect,
        ...(rule["conditions"] !== undefined ? { conditions: rule["conditions"] as Record<string, unknown> } : {}),
        ...(approval !== undefined ? { approval: approval as ACLRule["approval"] } : {}),
        ...(typeof rule["description"] === "string" ? { description: rule["description"] } : {}),
      };
    });
    const acl = new ACL({ rules, defaultEffect: defaultEffect as ACLEffect });
    acl._yamlPath = yamlPath;
    acl._auditLogger = auditLogger ?? null;
    return acl;
  }

  /** Load the conventional `<acl.root>/global_acl.yaml` from a config host. */
  static discover(config: {
    get(key: string, fallback?: unknown): unknown;
    resolvePath(key: string): string | undefined;
    readonly projectRoot?: string;
  }): ACL | null {
    const rawRoot = config.get("acl.root", "./acl");
    if (rawRoot === null || rawRoot === undefined) return null;
    // `Config.resolvePath()` is key-oriented: it reads the key and resolves the
    // value against the project root. Passing the VALUE here read `get("acl")`
    // instead, so discovery returned null for every real configuration.
    let resolved = config.resolvePath("acl.root");
    if (!resolved) {
      const fallback = rawRoot === "" ? "./acl" : String(rawRoot);
      resolved = path.isAbsolute(fallback)
        ? fallback
        : path.resolve(config.projectRoot ?? process.cwd(), fallback);
    }
    if (!resolved) return null;
    let policyPath = resolved;
    if (!fs.existsSync(policyPath)) return null;
    if (fs.statSync(policyPath).isDirectory()) {
      policyPath = path.join(policyPath, "global_acl.yaml");
      if (!fs.existsSync(policyPath)) return null;
    }
    return ACL.load(policyPath);
  }

  /** Structural findings for `apcore-cli acl validate` (diagnostics, never enforcement). */
  validateRules(): ReadonlyArray<ACLRuleFinding> {
    const known = new Set(["roles", "identity_types", "scopes", "max_call_depth", "arguments", "$or", "$and", "$not"]);
    const findings: ACLRuleFinding[] = [];
    const walk = (value: unknown, path: string, ruleIndex: number, effect: string): void => {
      if (!value || typeof value !== "object" || Array.isArray(value)) return;
      for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
        if (key.startsWith("$") && key !== "$or" && key !== "$and" && key !== "$not") {
          findings.push({
            ruleIndex,
            conditionPath: path ? `${path}.${key}` : key,
            conditionKey: key,
            effect,
            syncResolvable: false,
            asyncResolvable: false,
          });
          continue;
        }
        if (!known.has(key)) {
          const syncResolvable = SYNC_CONDITION_HANDLERS.has(key);
          const asyncResolvable = syncResolvable || ASYNC_CONDITION_HANDLERS.has(key);
          findings.push({
            ruleIndex,
            conditionPath: path ? `${path}.${key}` : key,
            conditionKey: key,
            effect,
            syncResolvable,
            asyncResolvable,
          });
          continue;
        }
        walk(child, path ? `${path}.${key}` : key, ruleIndex, effect);
        if (key === "$or" && Array.isArray(child)) {
          child.forEach((item, index) => {
            walk(item, `${path ? `${path}.` : ""}$or[${index}]`, ruleIndex, effect);
          });
        }
        if (key === "$and" && Array.isArray(child)) {
          child.forEach((item, index) => {
            walk(item, `${path ? `${path}.` : ""}$and[${index}]`, ruleIndex, effect);
          });
        }
      }
    };
    this.rules.forEach((rule, ruleIndex) => {
      walk(rule.conditions ?? {}, "", ruleIndex, rule.effect);
      for (const field of ["callers", "targets"] as const) {
        const patterns = rule[field];
        if (patterns[0] === "$not" && patterns[1] === "*") {
          findings.push({
            ruleIndex,
            conditionPath: field,
            conditionKey: null,
            effect: rule.effect,
            syncResolvable: false,
            asyncResolvable: false,
          });
        }
      }
    });
    return Object.freeze(findings) as ReadonlyArray<ACLRuleFinding>;
  }

  /** Re-read the YAML file this ACL was loaded from. */
  reload(): void {
    if (!this._yamlPath) return;
    const next = ACL.load(this._yamlPath, this._auditLogger);
    this.rules = next.rules;
    this.defaultEffect = next.defaultEffect;
  }

  checkAccess(
    callerId: string | null | undefined,
    targetId: string,
    context?: Context | null,
    options?: unknown,
  ): ACLDecision {
    const decision = this._decideAccess(callerId, targetId, context, options);
    this._emitAudit(callerId, targetId, context, decision);
    return decision;
  }

  private _emitAudit(
    callerId: string | null | undefined,
    targetId: string,
    context: Context | null | undefined,
    decision: ACLDecision,
  ): void {
    const logger = this._auditLogger;
    if (typeof logger !== "function") return;
    const identity = context?.identity;
    const entry = {
      timestamp: new Date().toISOString(),
      caller_id: callerId ?? "@external",
      target_id: targetId,
      decision: decision.access,
      reason: decision.reason,
      matched_rule: decision.matchedRuleIndex === null ? null : (this.rules[decision.matchedRuleIndex]?.description ?? null),
      matched_rule_index: decision.matchedRuleIndex,
      identity_type: identity?.type ?? null,
      roles: Array.isArray(identity?.roles) ? [...identity.roles] : [],
      call_depth: context?.callChain?.length ?? 0,
      trace_id: context?.traceId ?? null,
      handler_error: null,
      approval_required: decision.approvalRequired === true,
    };
    try {
      (logger as (value: unknown) => void)(entry);
    } catch {
      // Auditing MUST NOT change an access decision.
    }
  }

  private _decideAccess(
    callerId: string | null | undefined,
    targetId: string,
    context?: Context | null,
    options?: unknown,
  ): ACLDecision {
    const inputs = normalizeInputs(options);
    const effectiveCaller = callerId || "@external";
    const scopedIdentity = isScopeEnabledIdentity(context);
    let pendingApproval = false;

    for (let i = 0; i < this.rules.length; i++) {
      const rule = this.rules[i]!;
      const callerMatch = matchPatternList(rule.callers, effectiveCaller);
      const targetMatch = matchPatternList(rule.targets, targetId);
      if (!callerMatch || !targetMatch) continue;

      // Core §6.11: first otherwise-matching allow rule lacking top-level scopes MUST deny scoped identity.
      if (rule.effect === "allow" && scopedIdentity && !hasNonEmptyTopLevelScopes(rule.conditions)) {
        if (!rule.conditions || evaluateCondition(rule.conditions, context, inputs) === "match") {
          return {
            access: "deny",
            approvalRequired: false,
            matchedRuleIndex: i,
            reason: "scoped_identity_unscoped_allow_denied",
          };
        }
        continue;
      }

      if (!rule.conditions) {
        return {
          access: rule.effect,
          approvalRequired: rule.effect === "allow" && (rule.approval === "required" || pendingApproval),
          matchedRuleIndex: i,
          reason: "rule_match",
        };
      }
      const outcome = evaluateCondition(rule.conditions, context, inputs);
      if (outcome === "match") {
        return {
          access: rule.effect,
          approvalRequired: rule.effect === "allow" && (rule.approval === "required" || pendingApproval),
          matchedRuleIndex: i,
          reason: "rule_match",
        };
      }
      if (outcome === "unevaluable") {
        if (rule.effect === "deny") {
          return {
            access: "deny",
            approvalRequired: false,
            matchedRuleIndex: i,
            reason: "rule_unevaluable_fail_closed",
          };
        }
        // Per PROTOCOL_SPEC §6.1.1 rule 5: an unevaluable allow rule carrying approval='required'
        // records a pending approval requirement that composes with whatever later grants access.
        if (rule.approval === "required") {
          pendingApproval = true;
        }
      }
    }
    // Core §6.11: default_effect='allow' MUST NEVER grant access to a scope-enabled identity.
    const finalAccess: ACLEffect = scopedIdentity ? "deny" : this.defaultEffect;
    return {
      access: finalAccess,
      approvalRequired: finalAccess === "allow" && pendingApproval,
      matchedRuleIndex: null,
      reason: scopedIdentity
        ? "scoped_identity_default_denied"
        : this.rules.length === 0
          ? "no_rules"
          : "default_effect",
    };
  }

  evaluateVisibility(
    callerId: string | null | undefined,
    targetId: string,
    context?: Context | null,
  ): ACLVisibilityResult {
    const effectiveCaller = callerId || "@external";
    const scopedIdentity = isScopeEnabledIdentity(context);
    let conditional = false;
    let pendingApproval = false;

    for (const rule of this.rules) {
      const callerMatch = matchPatternList(rule.callers, effectiveCaller);
      const targetMatch = matchPatternList(rule.targets, targetId);
      if (!callerMatch || !targetMatch) continue;

      if (rule.effect === "allow" && scopedIdentity && !hasNonEmptyTopLevelScopes(rule.conditions)) {
        if (!rule.conditions) {
          return { visible: false, approvalRequired: false, approvalConditional: false };
        }
        const nonArg = hasArgumentConditions(rule.conditions)
          ? stripArgumentConditions(rule.conditions)
          : rule.conditions;
        if (!nonArg || evaluateCondition(nonArg, context, null) === "match") {
          return { visible: false, approvalRequired: false, approvalConditional: false };
        }
        continue;
      }

      if (!rule.conditions) {
        return {
          visible: rule.effect === "allow",
          approvalRequired: rule.effect === "allow" && (rule.approval === "required" || pendingApproval),
          approvalConditional: conditional,
        };
      }
      if (hasArgumentConditions(rule.conditions)) {
        const nonArg = stripArgumentConditions(rule.conditions);
        if (nonArg) {
          const preOutcome = evaluateCondition(nonArg, context, null);
          if (preOutcome === "no_match") continue;
          if (preOutcome === "unevaluable" && rule.effect === "deny") {
            return { visible: false, approvalRequired: false, approvalConditional: false };
          }
          if (preOutcome === "unevaluable") {
            if (rule.effect === "allow" && rule.approval === "required") {
              pendingApproval = true;
            }
            continue;
          }
        }
        if (rule.effect === "allow") {
          return {
            visible: true,
            approvalRequired: rule.approval === "required" || pendingApproval,
            approvalConditional: true,
          };
        }
        conditional = true;
        continue;
      }
      const outcome = evaluateCondition(rule.conditions, context, null);
      if (outcome === "match") {
        return {
          visible: rule.effect === "allow",
          approvalRequired: rule.effect === "allow" && (rule.approval === "required" || pendingApproval),
          approvalConditional: conditional,
        };
      }
      if (outcome === "unevaluable") {
        if (rule.effect === "deny") {
          return { visible: false, approvalRequired: false, approvalConditional: false };
        }
        if (rule.approval === "required") {
          pendingApproval = true;
        }
      }
    }
    const finalVisible = scopedIdentity ? false : this.defaultEffect === "allow";
    return {
      visible: finalVisible,
      approvalRequired: finalVisible && pendingApproval,
      approvalConditional: finalVisible ? conditional : false,
    };
  }
}

export class ACLAuthorizer implements Authorizer {
  readonly acl: ACL;

  constructor(acl: ACL) {
    this.acl = acl;
  }

  async authorize(request: AuthorizationRequest): Promise<AuthorizationDecision> {
    const callerId = request.callerId ?? request.context.callerId ?? null;
    const annRequiresApproval = Boolean(request.annotations?.requiresApproval);
    try {
      if (request.phase === "pre_execute") {
        const vis = this.acl.evaluateVisibility(callerId, request.moduleId, request.context);
        if (!vis.visible) {
          return Object.freeze({
            verdict: "deny" as const,
            reason: `Access denied for '${request.moduleId}'`,
          });
        }
        if (vis.approvalConditional) {
          return Object.freeze({
            verdict: "allow_conditional" as const,
            reason: "Deferred to post_validation for conditional/argument policy evaluation",
            approvalRequired: false,
          });
        }
        if (vis.approvalRequired || annRequiresApproval) {
          return Object.freeze({
            verdict: "require_approval" as const,
            reason: `Approval required for '${request.moduleId}'`,
            approvalRequired: true,
          });
        }
        return Object.freeze({ verdict: "allow" as const, reason: "rule_match" });
      }

      const decision = this.acl.checkAccess(callerId, request.moduleId, request.context, request.inputs);
      const ruleId = decision.matchedRuleIndex !== null ? String(decision.matchedRuleIndex) : null;
      if (decision.access !== "allow") {
        return Object.freeze({
          verdict: "deny" as const,
          reason: decision.reason,
          ruleId,
        });
      }
      if (decision.approvalRequired || annRequiresApproval) {
        return Object.freeze({
          verdict: "require_approval" as const,
          reason: decision.reason,
          ruleId,
          approvalRequired: true,
        });
      }
      return Object.freeze({
        verdict: "allow" as const,
        reason: decision.reason,
        ruleId,
      });
    } catch (err) {
      return Object.freeze({
        verdict: "deny" as const,
        reason: `ACL evaluation error: ${err instanceof Error ? err.message : String(err)}`,
      });
    }
  }

  checkVisibility(
    moduleId: string,
    descriptor: ModuleDescriptor,
    context: Context,
  ): AuthorizerVisibilityDecision {
    const annRequiresApproval = Boolean(descriptor?.annotations?.requiresApproval);
    try {
      const vis = this.acl.evaluateVisibility(context.callerId ?? null, moduleId, context);
      if (!vis.visible) {
        return Object.freeze({ visible: false, accessHint: "denied" as const });
      }
      if (vis.approvalConditional) {
        return Object.freeze({ visible: true, accessHint: "conditional" as const });
      }
      if (vis.approvalRequired || annRequiresApproval) {
        return Object.freeze({ visible: true, accessHint: "requires_approval" as const });
      }
      return Object.freeze({ visible: true, accessHint: "allowed" as const });
    } catch (err) {
      return Object.freeze({
        visible: false,
        accessHint: "denied" as const,
        reason: `ACL visibility evaluation error: ${err instanceof Error ? err.message : String(err)}`,
      });
    }
  }
}
