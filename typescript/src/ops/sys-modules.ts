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
  ModuleError,
  ModuleNotFoundError,
  ModuleReloadConflictError,
  ReloadFailedError,
  SchemaValidationError,
  annotationsToJSON,
  createAnnotations,
  governanceUnion,
  type Authorizer,
  type ModuleDescriptor,
  type Registry,
} from "apcore-js";
import { validateDrainHookPair } from "../internal/drain-hooks.js";
import type { AuditStore } from "./audit.js";
import { SysModuleRegistrationError } from "./errors.js";
import { auditPayloadExtras, extractActorId } from "./identity.js";
import { HEALTH_MODULE_SCHEMA, HEALTH_SUMMARY_SCHEMA } from "./health-schemas.js";
import type { MetricsCollector } from "./metrics.js";
import { ToggleFeatureModule, ToggleState, type OpsEventEmitterLike } from "./toggle.js";
import { UpdateConfigModule, type ConfigStoreLike } from "./update-config.js";
import { UsageCollector } from "./usage.js";
import { UsageModule, UsageSummaryModule } from "./usage-modules.js";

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
    options?: { versionSlot?: string | null; timeoutMs?: number; timeoutPolicy?: "abort" | "continue_waiting"; operationId?: string },
  ): Promise<{
    readonly outcome: string;
    readonly reason?: string;
    readonly versionSlot?: string;
    readonly drainTimedOut?: boolean;
    readonly abortReason?: "drain_timeout" | "drain_error";
    readonly previousReady?: boolean;
    readonly errorCode?: string;
    readonly errorPhase?: string;
  }>;
}

const DEFAULT_HEALTHY_THRESHOLD = 0.01;
const ERROR_THRESHOLD = 0.10;

function classifyHealth(errorRate: number, total: number, healthyThreshold: number) {
  if (total === 0) return "unknown";
  if (errorRate >= ERROR_THRESHOLD) return "error";
  if (errorRate > 0 && errorRate >= healthyThreshold) return "degraded";
  return "healthy";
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
  readonly outputSchema = structuredClone(HEALTH_MODULE_SCHEMA);
  readonly annotations = createAnnotations({ readonly: true, idempotent: true, openWorld: false });

  private readonly _registry: Registry;
  private readonly _metrics: MetricsCollector | null;

  constructor(
    registry: Registry,
    options: { metricsCollector?: MetricsCollector | null; toggleState?: ToggleState | null } = {},
  ) {
    this._registry = registry;
    this._metrics = options.metricsCollector ?? null;
  }

  execute(inputs: Record<string, unknown>): Record<string, unknown> {
    return this.report(inputs.module_id, DEFAULT_HEALTHY_THRESHOLD);
  }

  report(moduleId: unknown, healthyThreshold: number): Record<string, unknown> {
    if (typeof moduleId !== "string" || !moduleId) {
      throw new InvalidInputError("module_id must be a non-empty string");
    }
    if (!this._registry.get(moduleId)) {
      throw new ModuleNotFoundError(moduleId);
    }
    const { total, errors } = this._metrics?.getCallCounts(moduleId) ?? { total: 0, errors: 0 };
    const avgLatencyMs = this._metrics?.getAvgLatencyMs(moduleId) ?? 0;
    const errorRate = total > 0 ? errors / total : 0;
    const status = classifyHealth(errorRate, total, healthyThreshold);
    return {
      module_id: moduleId,
      status,
      error_rate: errorRate,
      total_calls: total,
      error_count: errors,
      avg_latency_ms: avgLatencyMs,
    };
  }
}

export class HealthSummaryModule {
  readonly moduleId = "system.health.summary";
  readonly description = "Return aggregated health status across all registered modules.";
  readonly inputSchema = {
    type: "object", additionalProperties: false,
    properties: {
      error_rate_threshold: { type: "number", minimum: 0, maximum: 1 },
      include_healthy: { type: "boolean" },
    },
  };
  readonly outputSchema = structuredClone(HEALTH_SUMMARY_SCHEMA);
  readonly annotations = createAnnotations({ readonly: true, idempotent: true, openWorld: false });

  private readonly _health: HealthModule;
  private readonly _registry: Registry;
  private readonly _projectName: string;

  constructor(health: HealthModule, registry: Registry, projectName = "apcore", private readonly projectVersion: string | null = null) {
    this._health = health;
    this._registry = registry;
    this._projectName = projectName || "apcore";
  }

  execute(inputs: Record<string, unknown> = {}): Record<string, unknown> {
    const ids = [...this._registry.list()].sort();
    const counts = { healthy: 0, degraded: 0, error: 0, unknown: 0 };
    const threshold = typeof inputs.error_rate_threshold === "number" ? inputs.error_rate_threshold : DEFAULT_HEALTHY_THRESHOLD;
    const modules = ids.map((mid) => {
      const info = this._health.report(mid, threshold);
      const st = info.status as keyof typeof counts;
      counts[st]++;
      return { module_id: mid, status: st, error_rate: info.error_rate };
    }).filter((info) => inputs.include_healthy !== false || info.status !== "healthy");
    return {
      project: { name: this._projectName, version: this.projectVersion },
      summary: { total_modules: ids.length, ...counts },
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
    annotations: def.annotations ? annotationsToJSON(def.annotations) : null,
    tags: [...(def.tags ?? [])],
    dependencies: (def.dependencies ?? []).map(({ moduleId, version, optional }) => ({
      module_id: moduleId,
      version,
      optional,
    })),
    metadata: (raw.metadata as Record<string, unknown> | null | undefined) ?? null,
  };
}

function visibleManifestEntry(
  registry: Registry,
  authorizer: Authorizer | null,
  moduleId: string,
  context?: Context,
): Record<string, unknown> {
  const { module, descriptor } = registry.resolveSlotSnapshot(moduleId);
  if (!descriptor || !checkModuleVisibility(authorizer, moduleId, descriptor, context).visible) {
    throw new ModuleNotFoundError(moduleId);
  }
  const entry = descriptorToManifestEntry(descriptor);
  const governance = governanceUnion((module as { annotations?: unknown }).annotations, descriptor.annotations);
  if (governance) {
    entry.annotations = {
      ...(entry.annotations as Record<string, unknown> | null),
      requires_approval: governance.requiresApproval,
      destructive: governance.destructive,
    };
  }
  return entry;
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
    return visibleManifestEntry(this._registry, this._authorizer, moduleId, context);
  }
}

export class ManifestFullModule {
  readonly moduleId = "system.manifest.full";
  readonly description = "Return descriptors for all registered modules visible to the caller.";
  readonly inputSchema = {
    type: "object", additionalProperties: false,
    properties: {
      prefix: { type: ["string", "null"] },
      tags: { type: ["array", "null"], items: { type: "string" } },
      include_schemas: { type: "boolean" },
      include_source_paths: { type: "boolean" },
    },
  };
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

  execute(inputs: Record<string, unknown> = {}, context?: Context): Record<string, unknown> {
    const modules: Record<string, unknown>[] = [];
    const prefix = typeof inputs.prefix === "string" ? inputs.prefix : undefined;
    const tags = Array.isArray(inputs.tags) ? inputs.tags : undefined;
    for (const mid of [...this._registry.list({ prefix, tags })].sort()) {
      let entry: Record<string, unknown>;
      try {
        entry = visibleManifestEntry(this._registry, this._authorizer, mid, context);
      } catch (error) {
        if (error instanceof ModuleNotFoundError) continue;
        throw error;
      }
      if (inputs.include_schemas === false) entry.input_schema = entry.output_schema = null;
      if (inputs.include_source_paths === false) entry.source_path = null;
      modules.push(entry);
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

const ALLOWED_RELOAD_KEYS = new Set(["module_id", "path_filter", "reason", "timeout_ms", "lifecycle"]);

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
      lifecycle: {
        type: "object", additionalProperties: false,
        properties: {
          drain_timeout_ms: { type: "integer", minimum: 0, maximum: 2_147_483_647 },
          on_drain_timeout: { enum: ["abort_reload", "continue_waiting"] },
        },
      },
    },
  };
  readonly outputSchema = {
    type: "object",
    required: ["success", "module_id"],
    additionalProperties: false,
    properties: {
      success: { type: "boolean" },
      module_id: { type: ["string", "null"] },
      previous_version: { type: "string" },
      new_version: { type: "string" },
      reload_duration_ms: { type: "number" },
      reloaded_modules: { type: "array", items: { type: "string" } },
      lifecycle_report: { type: "object" },
    },
  };
  readonly annotations = createAnnotations({
    readonly: false,
    destructive: false,
    idempotent: true,
    requiresApproval: true,
    openWorld: false,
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
    let timeoutMs = typeof inputs.timeout_ms === "number" ? inputs.timeout_ms : undefined;
    let timeoutPolicy: "abort" | "continue_waiting" | undefined;
    let operationId: string | undefined;
    if ("lifecycle" in inputs) {
      const lifecycle = inputs.lifecycle;
      if (lifecycle === null || typeof lifecycle !== "object" || Array.isArray(lifecycle) ||
          Object.keys(lifecycle).some((key) => key !== "drain_timeout_ms" && key !== "on_drain_timeout")) {
        throw new InvalidInputError("Invalid lifecycle reload options");
      }
      const options = lifecycle as Record<string, unknown>;
      const deadline = "drain_timeout_ms" in options ? options.drain_timeout_ms : 5000;
      const policy = "on_drain_timeout" in options ? options.on_drain_timeout : "abort_reload";
      if (typeof deadline !== "number" || !Number.isSafeInteger(deadline) || deadline < 0 || deadline > 2_147_483_647 ||
          (policy !== "abort_reload" && policy !== "continue_waiting")) {
        throw new InvalidInputError("Invalid lifecycle reload options");
      }
      if (timeoutMs !== undefined) throw new InvalidInputError("timeout_ms and lifecycle are mutually exclusive");
      timeoutMs = deadline;
      timeoutPolicy = policy === "abort_reload" ? "abort" : "continue_waiting";
      operationId = `rld-${crypto.randomUUID().replaceAll("-", "")}`;
    }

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
      this._rejectSelfReload(moduleId);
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
      if (matchGlobA25(pathFilter, this.moduleId)) this._rejectSelfReload(this.moduleId);
      targets = [...this._registry.list()]
        .filter((mid) => !mid.startsWith("system.") && matchGlobA25(pathFilter, mid))
        .sort();
      correlationId = targets.length > 0 ? `rld-${crypto.randomUUID().slice(0, 12)}` : "";
    }

    if (!this._reloader && (!operationId || targets.length > 0)) {
      throw new ReloadFailedError(
        typeof moduleId === "string" ? moduleId : typeof pathFilter === "string" ? pathFilter : this.moduleId,
        "No reloader is configured for system.control.reload_module",
      );
    }
    if (operationId) {
      for (const target of targets) validateDrainHookPair(this._registry.get(target));
    }

    const started = performance.now();
    const reloaded: string[] = [];
    const rows: Record<string, unknown>[] = [];
    let versionSlot: string | undefined;
    correlationId = operationId ?? correlationId;
    for (const target of targets) {
      let res: Awaited<ReturnType<ReloaderLike["reload"]>>;
      try {
        res = await this._reloader!.reload(target, operationId ? { timeoutMs, timeoutPolicy, operationId } : { timeoutMs });
      } catch (error) {
        if (!operationId) throw error;
        rows.push({ module_id: target, phase: "done", outcome: error instanceof ModuleNotFoundError ? "absent" : "failed",
          error: { code: error instanceof ModuleError ? error.code : "GENERAL_INTERNAL_ERROR", phase: "pending" } });
        continue;
      }
      if (operationId) {
        const row: Record<string, unknown> = {
          module_id: target, phase: "done", outcome: res.outcome === "reloaded" ? "reloaded" : "failed",
          drain_timed_out: res.drainTimedOut ?? false,
        };
        if (res.abortReason) {
          row.abort_reason = res.abortReason;
          row.outcome = res.previousReady ? "retained_ready" : "retained_unavailable";
        } else if (res.outcome !== "reloaded") {
          row.compensation = res.previousReady ? "restored" : "failed";
        }
        if (res.errorCode) row.error = { code: res.errorCode, phase: res.errorPhase ?? "pending" };
        rows.push(row);
        if (res.outcome !== "reloaded") {
          this._emitter?.emit({
            eventType: "apcore.registry.module_reload_failed",
            moduleId: target,
            timestamp: new Date().toISOString(),
            severity: "error",
            data: Object.freeze({ ...row, operation_id: operationId }),
          });
        }
      }
      if (res.outcome !== "reloaded") {
        if (operationId) continue;
        throw new ReloadFailedError(target, res.reason ?? `Reload aborted for module '${target}'`);
      }
      reloaded.push(target);
      versionSlot = res.versionSlot;

      if (this._auditStore) {
        try {
          this._auditStore.append({
            timestamp: new Date().toISOString(),
            action: "reload_module",
            targetModuleId: target,
            actorId: extractActorId(context),
            actorType: context?.identity?.type ?? "unknown",
            traceId: context?.traceId ?? "",
            change: {
              reason,
              path_filter: pathFilter ?? null,
              ...(versionSlot === undefined ? {} : { before: versionSlot, after: versionSlot }),
            },
            correlationId,
          });
        } catch (error) {
          if (!operationId) throw error;
          console.warn(`[apcore-kit:ops] Failed to append post-reload audit for '${target}'`);
        }
      }

      if (this._emitter) {
        const data: Record<string, unknown> = {
          module_id: target,
          reason,
          ...auditPayloadExtras(context),
        };
        if (correlationId) data.correlation_id = correlationId;
        if (operationId) data.operation_id = operationId;
        if (versionSlot !== undefined) {
          data.previous_version = versionSlot;
          data.new_version = versionSlot;
        }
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
    const success = reloaded.length === targets.length;
    const result: Record<string, unknown> = {
      success,
      module_id: typeof moduleId === "string" ? moduleId : null,
      reload_duration_ms: durationMs,
    };
    if (typeof moduleId !== "string") {
      result.reloaded_modules = reloaded;
    } else if (versionSlot !== undefined) {
      result.previous_version = versionSlot;
      result.new_version = versionSlot;
    }
    if (operationId) {
      result.lifecycle_report = {
        operation_id: operationId,
        kind: "reload",
        status: success ? "completed" : "failed",
        modules: rows,
        event_flush: "not_applicable",
      };
    }
    return result;
  }

  private _rejectSelfReload(target: string): void {
    if (target === this.moduleId && this._registry.get(target)) {
      throw new ReloadFailedError(target, "The reload control module cannot reload itself");
    }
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
  failOnError?: boolean;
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
  let projectVersion: string | null = null;
  if (options.config) {
    if (typeof (options.config as ConfigStoreLike).get === "function") {
      const name = (options.config as ConfigStoreLike).get("project.name", null);
      if (typeof name === "string" && name) projectName = name;
      const version = (options.config as ConfigStoreLike).get("project.version", null);
      if (typeof version === "string") projectVersion = version;
    } else {
      const proj = (options.config as Record<string, unknown>).project as Record<string, unknown> | undefined;
      if (typeof proj?.name === "string" && proj.name) projectName = proj.name;
      if (typeof proj?.version === "string") projectVersion = proj.version;
    }
  }
  const sensitiveKeys = extractTsSensitiveKeys(options.config, options.sensitiveKeys);
  const health = new HealthModule(registry, {
    metricsCollector: options.metricsCollector,
    toggleState: state,
  });
  const usageCollector = options.usageCollector ?? new UsageCollector();
  const modules: Array<{ readonly moduleId: string }> = [
    health,
    new HealthSummaryModule(health, registry, projectName, projectVersion),
    new ManifestModule(registry, options.authorizer),
    new ManifestFullModule(registry, options.authorizer, projectName),
    new ManifestSearchModule(registry, options.authorizer),
    new UsageModule(registry, usageCollector),
    new UsageSummaryModule(usageCollector),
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
      if (options.failOnError) {
        throw new SysModuleRegistrationError(mod.moduleId, err instanceof Error ? err : new Error(String(err)));
      }
      console.error(`Failed to register system module ${mod.moduleId}: ${String(err)}`);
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
