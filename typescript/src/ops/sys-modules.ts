/**
 * Control-plane & introspection system modules for `apcore-kit/ops`.
 *
 * Pure in-memory; zero disk overrides, zero retired dependency-graph magic,
 * and zero `toolkit` imports.
 */

import crypto from "node:crypto";
import {
  Context,
  InvalidInputError,
  ModuleNotFoundError,
  ModuleReloadConflictError,
  ReloadFailedError,
  SchemaValidationError,
  SysModuleRegistrationError,
  createAnnotations,
  type Authorizer,
  type ModuleDescriptor,
  type Registry,
  type UsageCollector,
} from "apcore-js";
import type { AuditStore } from "./audit.js";
import { auditPayloadExtras, extractCallerId } from "./identity.js";
import type { MetricsCollector } from "./metrics.js";
import { ToggleFeatureModule, ToggleState, type OpsEventEmitterLike } from "./toggle.js";
import { UpdateConfigModule, type ConfigStoreLike } from "./update-config.js";

/** Glob-dialect A25 matcher: `*` and `?` only; brackets and other chars are literals. */
function matchGlobA25(pattern: string, target: string): boolean {
  let pi = 0;
  let ti = 0;
  let star = -1;
  let match = 0;
  while (ti < target.length) {
    if (pi < pattern.length && (pattern[pi] === "?" || pattern[pi] === target[ti])) {
      pi++;
      ti++;
    } else if (pi < pattern.length && pattern[pi] === "*") {
      star = pi;
      match = ti;
      pi++;
    } else if (star !== -1) {
      pi = star + 1;
      match++;
      ti = match;
    } else {
      return false;
    }
  }
  while (pi < pattern.length && pattern[pi] === "*") pi++;
  return pi === pattern.length;
}

export interface ReloaderLike {
  reload(
    moduleId: string,
    options?: { versionSlot?: string | null; timeoutMs?: number },
  ): Promise<{ readonly outcome: string; readonly reason?: string }>;
}

export class HealthModule {
  readonly moduleId = "system.health.module";
  readonly description = "Inspect health metrics and error rate for a single registered module.";
  readonly inputSchema = {
    type: "object",
    required: ["module_id"],
    additionalProperties: false,
    properties: { module_id: { type: "string", minLength: 1 } },
  };
  readonly outputSchema = {
    type: "object",
    required: ["module_id", "status", "error_rate", "total_calls", "error_calls"],
  };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true });

  private readonly _registry: Registry;
  private readonly _metrics: MetricsCollector | null;
  private readonly _toggleState: ToggleState | null;

  constructor(
    registry: Registry,
    options: { metricsCollector?: MetricsCollector | null; toggleState?: ToggleState | null } = {},
  ) {
    this._registry = registry;
    this._metrics = options.metricsCollector ?? null;
    this._toggleState = options.toggleState ?? null;
  }

  execute(inputs: Record<string, unknown>): Record<string, unknown> {
    const moduleId = inputs.module_id;
    if (typeof moduleId !== "string" || !moduleId) {
      throw new InvalidInputError("module_id must be a non-empty string");
    }
    if (!this._registry.get(moduleId)) {
      throw new ModuleNotFoundError(moduleId);
    }
    const disabled = this._toggleState?.isDisabled(moduleId) ?? false;
    const { total, errors } = this._metrics?.getCallCounts(moduleId) ?? { total: 0, errors: 0 };
    const avgLatencyMs = this._metrics?.getAvgLatencyMs(moduleId) ?? 0;
    const errorRate = total > 0 ? errors / total : 0;
    const status = disabled ? "disabled" : errorRate >= 0.5 ? "error" : errorRate > 0 ? "degraded" : "healthy";
    return {
      module_id: moduleId,
      status,
      error_rate: errorRate,
      total_calls: total,
      error_calls: errors,
      avg_latency_ms: avgLatencyMs,
    };
  }
}

export class HealthSummaryModule {
  readonly moduleId = "system.health.summary";
  readonly description = "Return aggregated health status across all registered modules.";
  readonly inputSchema = { type: "object", additionalProperties: false, properties: {} };
  readonly outputSchema = {
    type: "object",
    required: ["overall_status", "project_name", "total_modules", "healthy", "degraded", "error", "disabled", "modules"],
  };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true });

  private readonly _health: HealthModule;
  private readonly _registry: Registry;
  private readonly _projectName: string;

  constructor(health: HealthModule, registry: Registry, projectName = "apcore") {
    this._health = health;
    this._registry = registry;
    this._projectName = projectName || "apcore";
  }

  execute(): Record<string, unknown> {
    const ids = [...this._registry.list()].sort();
    const counts = { healthy: 0, degraded: 0, error: 0, disabled: 0 };
    const modules = ids.map((mid) => {
      const info = this._health.execute({ module_id: mid });
      const st = info.status as keyof typeof counts;
      counts[st]++;
      return info;
    });
    const overallStatus = counts.error > 0 ? "error" : counts.degraded > 0 ? "degraded" : "healthy";
    return {
      overall_status: overallStatus,
      project_name: this._projectName,
      total_modules: ids.length,
      ...counts,
      modules,
    };
  }
}

const VALID_VISIBLE_HINTS = new Set(["allowed", "requires_approval", "conditional"]);

function checkModuleVisibility(
  authorizer: Authorizer | null,
  moduleId: string,
  descriptor: ModuleDescriptor,
  context?: Context,
): { visible: boolean; accessHint: "allowed" | "requires_approval" | "conditional" | "denied" } {
  if (!authorizer) return { visible: true, accessHint: "allowed" };
  try {
    const ctx = context ?? Context.create();
    const decision = authorizer.checkVisibility(moduleId, descriptor, ctx);
    if (!decision || typeof decision.visible !== "boolean" || !decision.visible) {
      return { visible: false, accessHint: "denied" };
    }
    if (typeof decision.accessHint !== "string" || !VALID_VISIBLE_HINTS.has(decision.accessHint)) {
      return { visible: false, accessHint: "denied" };
    }
    return {
      visible: true,
      accessHint: decision.accessHint as "allowed" | "requires_approval" | "conditional",
    };
  } catch {
    return { visible: false, accessHint: "denied" };
  }
}

function descriptorToManifestEntry(def: ModuleDescriptor): Record<string, unknown> {
  const raw = def as unknown as Record<string, unknown>;
  return {
    module_id: def.moduleId,
    description: def.description ?? "",
    documentation: (raw.documentation as string | null | undefined) ?? null,
    source_path: (raw.sourcePath as string | null | undefined) ?? null,
    input_schema: def.inputSchema ?? null,
    output_schema: def.outputSchema ?? null,
    annotations: def.annotations ?? null,
    tags: [...(def.tags ?? [])],
    dependencies: Array.isArray(raw.dependencies) ? [...raw.dependencies] : [],
    metadata: (raw.metadata as Record<string, unknown> | null | undefined) ?? null,
  };
}

export class ManifestModule {
  readonly moduleId = "system.manifest.module";
  readonly description = "Return manifest descriptor metadata for a single module.";
  readonly inputSchema = {
    type: "object",
    required: ["module_id"],
    additionalProperties: false,
    properties: { module_id: { type: "string", minLength: 1 } },
  };
  readonly outputSchema = { type: "object", required: ["module_id", "description"] };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true, openWorld: false });

  private readonly _registry: Registry;
  private readonly _authorizer: Authorizer | null;
  constructor(registry: Registry, authorizer?: Authorizer | null) {
    this._registry = registry;
    this._authorizer = authorizer ?? null;
  }

  execute(inputs: Record<string, unknown>, context?: Context): Record<string, unknown> {
    const moduleId = inputs.module_id;
    if (typeof moduleId !== "string" || !moduleId) {
      throw new InvalidInputError("module_id must be a non-empty string");
    }
    const def = this._registry.getDefinition(moduleId);
    if (!def || !checkModuleVisibility(this._authorizer, moduleId, def, context).visible) {
      throw new ModuleNotFoundError(moduleId);
    }
    return descriptorToManifestEntry(def);
  }
}

export class ManifestFullModule {
  readonly moduleId = "system.manifest.full";
  readonly description = "Return descriptors for all registered modules visible to the caller.";
  readonly inputSchema = { type: "object", additionalProperties: false, properties: {} };
  readonly outputSchema = {
    type: "object",
    required: ["project_name", "module_count", "modules"],
    additionalProperties: false,
    properties: {
      project_name: { type: "string" },
      module_count: { type: "integer" },
      modules: { type: "array", items: { type: "object" } },
    },
  };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true, openWorld: false });

  private readonly _registry: Registry;
  private readonly _authorizer: Authorizer | null;
  private readonly _projectName: string;
  constructor(registry: Registry, authorizer?: Authorizer | null, projectName = "apcore") {
    this._registry = registry;
    this._authorizer = authorizer ?? null;
    this._projectName = projectName || "apcore";
  }

  execute(_inputs?: Record<string, unknown>, context?: Context): Record<string, unknown> {
    const modules: Record<string, unknown>[] = [];
    for (const mid of [...this._registry.list()].sort()) {
      const def = this._registry.getDefinition(mid);
      if (!def || !checkModuleVisibility(this._authorizer, mid, def, context).visible) continue;
      modules.push(descriptorToManifestEntry(def));
    }
    return {
      project_name: this._projectName,
      module_count: modules.length,
      modules,
    };
  }
}

export class ManifestSearchModule {
  readonly moduleId = "system.manifest.search";
  readonly description = "Search registered modules visible to the caller by query, tag, or prefix.";
  readonly inputSchema = {
    type: "object",
    additionalProperties: false,
    properties: {
      query: { type: "string" },
      tag: { type: "string" },
      prefix: { type: "string" },
    },
  };
  readonly outputSchema = {
    type: "object",
    required: ["items", "next_cursor"],
    additionalProperties: false,
    properties: {
      items: { type: "array", items: { type: "object" } },
      next_cursor: { type: ["string", "null"] },
    },
  };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true, openWorld: false });

  private readonly _registry: Registry;
  private readonly _authorizer: Authorizer | null;
  constructor(registry: Registry, authorizer?: Authorizer | null) {
    this._registry = registry;
    this._authorizer = authorizer ?? null;
  }

  execute(inputs: Record<string, unknown>, context?: Context): Record<string, unknown> {
    const query = typeof inputs.query === "string" ? inputs.query.toLowerCase() : "";
    const tag = typeof inputs.tag === "string" ? inputs.tag : "";
    const prefix = typeof inputs.prefix === "string" ? inputs.prefix : "";
    const items: Record<string, unknown>[] = [];
    for (const mid of [...this._registry.list()].sort()) {
      if (prefix && !mid.startsWith(prefix)) continue;
      const def = this._registry.getDefinition(mid);
      if (!def) continue;
      const vis = checkModuleVisibility(this._authorizer, mid, def, context);
      if (!vis.visible) continue;
      const tags = [...(def.tags ?? [])];
      if (tag && !tags.includes(tag)) continue;
      if (query) {
        const hay = `${mid} ${String(def.description ?? "")}`.toLowerCase();
        if (!hay.includes(query)) continue;
      }
      items.push({
        module_id: def.moduleId,
        version: def.version ?? "1.0.0",
        description: def.description ?? "",
        tags,
        readonly: Boolean(def.annotations?.readonly),
        access_hint: vis.accessHint,
      });
    }
    return { items, next_cursor: null };
  }
}

export class UsageModule {
  readonly moduleId = "system.usage.module";
  readonly description = "Return usage summary for a single module.";
  readonly inputSchema = {
    type: "object",
    required: ["module_id"],
    additionalProperties: false,
    properties: {
      module_id: { type: "string", minLength: 1 },
      period: { type: "string" },
    },
  };
  readonly outputSchema = { type: "object", required: ["module_id", "call_count", "error_count"] };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true });

  private readonly _registry: Registry;
  private readonly _usage: UsageCollector | null;

  constructor(registry: Registry, usageCollector?: UsageCollector | null) {
    this._registry = registry;
    this._usage = usageCollector ?? null;
  }

  execute(inputs: Record<string, unknown>): Record<string, unknown> {
    const moduleId = inputs.module_id;
    if (typeof moduleId !== "string" || !moduleId) {
      throw new InvalidInputError("module_id must be a non-empty string");
    }
    if (!this._registry.get(moduleId)) {
      throw new ModuleNotFoundError(moduleId);
    }
    if (this._usage) {
      const stats = this._usage.getStats(moduleId);
      return {
        module_id: moduleId,
        call_count: stats.callCount,
        error_count: stats.errorCount,
        avg_latency_ms: stats.avgDurationMs,
      };
    }
    return { module_id: moduleId, call_count: 0, error_count: 0, avg_latency_ms: 0 };
  }
}

export class UsageSummaryModule {
  readonly moduleId = "system.usage.summary";
  readonly description = "Return aggregated usage statistics across all modules.";
  readonly inputSchema = {
    type: "object",
    additionalProperties: false,
    properties: { period: { type: "string" } },
  };
  readonly outputSchema = { type: "object", required: ["total_calls", "total_errors", "modules"] };
  readonly annotations = createAnnotations({ readonly: true, idempotent: true });

  private readonly _registry: Registry;
  private readonly _usage: UsageCollector | null;

  constructor(registry: Registry, usageCollector?: UsageCollector | null) {
    this._registry = registry;
    this._usage = usageCollector ?? null;
  }

  execute(): Record<string, unknown> {
    const single = new UsageModule(this._registry, this._usage);
    let totalCalls = 0;
    let totalErrors = 0;
    const modules = [...this._registry.list()].sort().map((mid) => {
      const info = single.execute({ module_id: mid });
      totalCalls += Number(info.call_count ?? 0);
      totalErrors += Number(info.error_count ?? 0);
      return info;
    });
    return { total_calls: totalCalls, total_errors: totalErrors, modules };
  }
}

const ALLOWED_RELOAD_KEYS = new Set(["module_id", "path_filter", "reason", "timeout_ms"]);

export class ReloadModule {
  readonly moduleId = "system.control.reload_module";
  readonly description = "Reload one module or modules matching a glob path_filter.";
  readonly inputSchema = {
    type: "object",
    additionalProperties: false,
    properties: {
      module_id: { type: "string", minLength: 1 },
      path_filter: { type: "string", minLength: 1 },
      reason: { type: "string" },
      timeout_ms: { type: "integer", minimum: 0 },
    },
  };
  readonly outputSchema = {
    type: "object",
    required: ["success", "module_id"],
    additionalProperties: false,
    properties: {
      success: { type: "boolean" },
      module_id: { type: ["string", "null"] },
      reload_duration_ms: { type: "number" },
      reloaded_modules: { type: "array", items: { type: "string" } },
    },
  };
  readonly annotations = createAnnotations({
    readonly: false,
    destructive: false,
    idempotent: true,
    requiresApproval: true,
  });

  private readonly _registry: Registry;
  private readonly _reloader: ReloaderLike | null;
  private readonly _auditStore: AuditStore | null;
  private readonly _emitter: OpsEventEmitterLike | null;

  constructor(
    registry: Registry,
    options: {
      reloader?: ReloaderLike | null;
      auditStore?: AuditStore | null;
      emitter?: OpsEventEmitterLike | null;
    } = {},
  ) {
    this._registry = registry;
    this._reloader = options.reloader ?? null;
    this._auditStore = options.auditStore ?? null;
    this._emitter = options.emitter ?? null;
  }

  async execute(inputs: Record<string, unknown>, context?: Context): Promise<Record<string, unknown>> {
    const unknownKeys = Object.keys(inputs).filter((k) => !ALLOWED_RELOAD_KEYS.has(k));
    if (unknownKeys.length > 0) {
      throw new SchemaValidationError(
        `Unknown reload input field(s): ${unknownKeys.sort().join(", ")}`,
        unknownKeys.sort().map((field) => ({ field, message: "additional property not allowed" })),
      );
    }

    const moduleId = inputs.module_id;
    const pathFilter = inputs.path_filter;
    const reason = typeof inputs.reason === "string" ? inputs.reason : "";
    const timeoutMs = typeof inputs.timeout_ms === "number" ? inputs.timeout_ms : undefined;

    if (moduleId !== undefined && pathFilter !== undefined) {
      throw new ModuleReloadConflictError("module_id and path_filter are mutually exclusive");
    }
    if (moduleId === undefined && pathFilter === undefined) {
      throw new InvalidInputError("Either module_id or path_filter must be provided");
    }

    let targets: string[];
    let correlationId = "";
    if (moduleId !== undefined) {
      if (typeof moduleId !== "string" || !moduleId) {
        throw new InvalidInputError("module_id must be a non-empty string");
      }
      if (moduleId.startsWith("system.")) {
        throw new InvalidInputError(`System module '${moduleId}' cannot be reloaded via reload_module`);
      }
      if (!this._registry.get(moduleId)) {
        throw new ModuleNotFoundError(moduleId);
      }
      targets = [moduleId];
    } else {
      if (typeof pathFilter !== "string" || !pathFilter) {
        throw new InvalidInputError("path_filter must be a non-empty string");
      }
      targets = [...this._registry.list()]
        .filter((mid) => !mid.startsWith("system.") && matchGlobA25(pathFilter, mid))
        .sort();
      correlationId = targets.length > 0 ? `rld-${crypto.randomUUID().slice(0, 12)}` : "";
    }

    if (!this._reloader) {
      throw new ReloadFailedError(
        typeof moduleId === "string" ? moduleId : typeof pathFilter === "string" ? pathFilter : this.moduleId,
        "No reloader is configured for system.control.reload_module",
      );
    }

    const started = performance.now();
    const reloaded: string[] = [];
    for (const target of targets) {
      const res = await this._reloader.reload(target, { timeoutMs });
      if (res.outcome !== "reloaded") {
        throw new ReloadFailedError(target, res.reason ?? `Reload aborted for module '${target}'`);
      }
      reloaded.push(target);

      if (this._auditStore) {
        this._auditStore.append({
          timestamp: new Date().toISOString(),
          action: "reload_module",
          targetModuleId: target,
          actorId: extractCallerId(context),
          actorType: context?.identity?.type ?? "unknown",
          traceId: context?.traceId ?? "",
          change: { reason, path_filter: pathFilter ?? null },
          correlationId,
        });
      }

      if (this._emitter) {
        const data: Record<string, unknown> = {
          module_id: target,
          reason,
          ...auditPayloadExtras(context),
        };
        if (correlationId) data.correlation_id = correlationId;
        this._emitter.emit({
          eventType: "apcore.module.reloaded",
          moduleId: target,
          timestamp: new Date().toISOString(),
          severity: "info",
          data: Object.freeze(data),
        });
      }
    }

    const durationMs = Math.round((performance.now() - started) * 1000) / 1000;
    if (typeof moduleId === "string") {
      return {
        success: true,
        module_id: moduleId,
        reload_duration_ms: durationMs,
      };
    }
    return {
      success: true,
      module_id: null,
      reloaded_modules: reloaded,
      reload_duration_ms: durationMs,
    };
  }
}

export interface RegisterSysModulesOptions {
  config?: ConfigStoreLike | Record<string, unknown> | null;
  toggleState?: ToggleState;
  metricsCollector?: MetricsCollector | null;
  usageCollector?: UsageCollector | null;
  reloader?: ReloaderLike | null;
  authorizer?: Authorizer | null;
  sensitiveKeys?: Iterable<string>;
  auditStore?: AuditStore | null;
  emitter?: OpsEventEmitterLike | null;
  includeControl?: boolean;
}

function extractTsSensitiveKeys(
  config: ConfigStoreLike | Record<string, unknown> | null | undefined,
  explicit?: Iterable<string>,
): string[] {
  const keys: string[] = [];
  if (explicit) {
    for (const k of explicit) {
      if (typeof k === "string" && k.trim()) keys.push(k);
    }
  }
  if (config) {
    const paths = [
      "obs.redaction.sensitive_keys",
      "observability.redaction.sensitive_keys",
      "redaction.sensitive_keys",
      "logging.sensitive_keys",
    ];
    if (typeof (config as ConfigStoreLike).get === "function") {
      const getter = (config as ConfigStoreLike).get.bind(config);
      for (const path of paths) {
        const val = getter(path, null);
        if (Array.isArray(val)) {
          for (const item of val) {
            if (typeof item === "string" && item.trim()) keys.push(item);
          }
        }
      }
    } else {
      const root = config as Record<string, unknown>;
      for (const path of paths) {
        let cur: unknown = Object.prototype.hasOwnProperty.call(root, path) ? root[path] : root;
        if (cur === root) {
          for (const seg of path.split(".")) {
            cur =
              cur && typeof cur === "object" && !Array.isArray(cur) && Object.prototype.hasOwnProperty.call(cur, seg)
                ? (cur as Record<string, unknown>)[seg]
                : undefined;
          }
        }
        if (Array.isArray(cur)) {
          for (const item of cur) {
            if (typeof item === "string" && item.trim()) keys.push(item);
          }
        }
      }
    }
  }
  return [...new Set(keys)];
}

function buildSysModules(
  registry: Registry,
  options: RegisterSysModulesOptions = {},
): Array<{ readonly moduleId: string }> {
  const state = options.toggleState ?? new ToggleState();
  let projectName = "apcore";
  if (options.config) {
    if (typeof (options.config as ConfigStoreLike).get === "function") {
      const name = (options.config as ConfigStoreLike).get("project.name", null);
      if (typeof name === "string" && name) projectName = name;
    } else {
      const proj = (options.config as Record<string, unknown>).project as Record<string, unknown> | undefined;
      if (typeof proj?.name === "string" && proj.name) projectName = proj.name;
    }
  }
  const sensitiveKeys = extractTsSensitiveKeys(options.config, options.sensitiveKeys);
  const health = new HealthModule(registry, {
    metricsCollector: options.metricsCollector,
    toggleState: state,
  });
  const modules: Array<{ readonly moduleId: string }> = [
    health,
    new HealthSummaryModule(health, registry, projectName),
    new ManifestModule(registry, options.authorizer),
    new ManifestFullModule(registry, options.authorizer, projectName),
    new ManifestSearchModule(registry, options.authorizer),
    new UsageModule(registry, options.usageCollector),
    new UsageSummaryModule(registry, options.usageCollector),
  ];
  if (options.includeControl ?? true) {
    modules.push(
      new ToggleFeatureModule(registry, state, {
        auditStore: options.auditStore,
        emitter: options.emitter,
      }),
      new UpdateConfigModule(options.config, {
        auditStore: options.auditStore,
        emitter: options.emitter,
        sensitiveKeys,
      }),
      new ReloadModule(registry, {
        reloader: options.reloader,
        auditStore: options.auditStore,
        emitter: options.emitter,
      }),
    );
  }
  return modules;
}

export async function registerSysModules(
  registry: Registry,
  options: RegisterSysModulesOptions = {},
): Promise<string[]> {
  const registered: string[] = [];
  for (const mod of buildSysModules(registry, options)) {
    try {
      await registry.registerInternal(mod.moduleId, mod);
      registered.push(mod.moduleId);
    } catch (err) {
      throw new SysModuleRegistrationError(
        mod.moduleId,
        err instanceof Error ? err : new Error(String(err)),
      );
    }
  }
  return registered;
}

/**
 * Synchronous registration for host builders that must compose system modules
 * before publishing a card or listener. Throws when a module's `onLoad` hook is
 * asynchronous, because a partially-registered `system.*` set is never valid.
 */
export function registerSysModulesSync(
  registry: Registry,
  options: RegisterSysModulesOptions = {},
): string[] {
  const registered: string[] = [];
  for (const mod of buildSysModules(registry, options)) {
    try {
      const pending = registry.registerInternal(mod.moduleId, mod);
      if (pending && typeof (pending as PromiseLike<void>).then === "function") {
        throw new Error(
          `System module '${mod.moduleId}' has an asynchronous onLoad hook; ` +
            "use the default asynchronous job scheduling instead",
        );
      }
      registered.push(mod.moduleId);
    } catch (err) {
      throw new SysModuleRegistrationError(
        mod.moduleId,
        err instanceof Error ? err : new Error(String(err)),
      );
    }
  }
  return registered;
}

export const registerOpsModules = registerSysModules;
