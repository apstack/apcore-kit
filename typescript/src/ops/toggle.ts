/**
 * Pure in-memory ToggleState and `system.control.toggle_feature` module.
 * Zero disk overrides; per-host-instance isolation.
 */

import {
  InvalidInputError,
  ModuleDisabledError,
  ModuleNotFoundError,
  createAnnotations,
  type Context,
  type Registry,
} from "apcore-js";
import type { AuditStore } from "./audit.js";
import { auditPayloadExtras, extractActorId } from "./identity.js";

export interface OpsEventEmitterLike {
  emit(event: {
    readonly eventType: string;
    readonly moduleId: string | null;
    readonly timestamp: string;
    readonly severity: string;
    readonly data: Readonly<Record<string, unknown>>;
  }): void;
}

export class ToggleState {
  private readonly _disabled = new Map<string, string>();

  disable(moduleId: string, reason = ""): boolean {
    const wasEnabled = !this._disabled.has(moduleId);
    this._disabled.set(moduleId, reason);
    return wasEnabled;
  }

  enable(moduleId: string): boolean {
    const wasEnabled = !this._disabled.has(moduleId);
    this._disabled.delete(moduleId);
    return wasEnabled;
  }

  isDisabled(moduleId: string): boolean {
    return this._disabled.has(moduleId);
  }

  reason(moduleId: string): string | undefined {
    return this._disabled.get(moduleId);
  }

  disabledModules(): ReadonlySet<string> {
    return new Set(this._disabled.keys());
  }

  snapshot(): Record<string, string> {
    return Object.fromEntries(this._disabled.entries());
  }
}

export function isModuleDisabled(moduleId: string, state: ToggleState): boolean {
  return state.isDisabled(moduleId);
}

export function checkModuleDisabled(moduleId: string, state: ToggleState): void {
  if (state.isDisabled(moduleId)) {
    throw new ModuleDisabledError(moduleId, {
      details: { reason: state.reason(moduleId) || "Disabled via system.control.toggle_feature" },
    });
  }
}

export interface ToggleFeatureModuleOptions {
  auditStore?: AuditStore | null;
  emitter?: OpsEventEmitterLike | null;
}

export class ToggleFeatureModule {
  readonly moduleId = "system.control.toggle_feature";
  readonly description = "Enable or disable a registered module in memory without modifying files on disk.";
  readonly inputSchema = {
    type: "object",
    required: ["module_id", "enabled", "reason"],
    additionalProperties: false,
    properties: {
      module_id: { type: "string", minLength: 1 },
      enabled: { type: "boolean" },
      reason: { type: "string", minLength: 1 },
    },
  };
  readonly outputSchema = {
    type: "object",
    required: ["success", "module_id", "enabled"],
    additionalProperties: false,
    properties: {
      success: { type: "boolean" },
      module_id: { type: "string" },
      enabled: { type: "boolean" },
    },
  };
  readonly annotations = createAnnotations({
    readonly: false,
    destructive: true,
    idempotent: true,
    requiresApproval: true,
    openWorld: false,
  });

  private readonly _registry: Registry;
  private readonly _state: ToggleState;
  private readonly _auditStore: AuditStore | null;
  private readonly _emitter: OpsEventEmitterLike | null;

  constructor(registry: Registry, state: ToggleState, options: ToggleFeatureModuleOptions = {}) {
    this._registry = registry;
    this._state = state;
    this._auditStore = options.auditStore ?? null;
    this._emitter = options.emitter ?? null;
  }

  execute(inputs: Record<string, unknown>, context?: Context): Record<string, unknown> {
    const targetId = inputs.module_id;
    const enabled = inputs.enabled;
    const reason = inputs.reason;
    if (typeof targetId !== "string" || !targetId) {
      throw new InvalidInputError("module_id must be a non-empty string");
    }
    if (typeof enabled !== "boolean") {
      throw new InvalidInputError("enabled must be a boolean");
    }
    if (typeof reason !== "string" || !reason) {
      throw new InvalidInputError("reason must be a non-empty string");
    }
    if (!this._registry.get(targetId)) {
      throw new ModuleNotFoundError(targetId);
    }
    if (targetId === this.moduleId) {
      if (!enabled) {
        throw new InvalidInputError("The toggle control module cannot disable itself");
      }
      return { success: true, module_id: targetId, enabled: true };
    }

    let prevEnabled: boolean;
    if (enabled) {
      this._registry.enable(targetId);
      prevEnabled = this._state.enable(targetId);
    } else {
      this._registry.disable(targetId);
      prevEnabled = this._state.disable(targetId, reason);
    }

    if (this._auditStore) {
      this._auditStore.append({
        timestamp: new Date().toISOString(),
        action: "toggle_feature",
        targetModuleId: targetId,
        actorId: extractActorId(context),
        actorType: context?.identity?.type ?? "unknown",
        traceId: context?.traceId ?? "",
        change: { before: prevEnabled, after: enabled, previous_state: prevEnabled, new_state: enabled, reason },
        correlationId: "",
      });
    }

    if (this._emitter) {
      this._emitter.emit({
        eventType: "apcore.module.toggled",
        moduleId: targetId,
        timestamp: new Date().toISOString(),
        severity: "info",
        data: Object.freeze({
          module_id: targetId,
          enabled,
          previous_state: prevEnabled,
          new_state: enabled,
          reason,
          ...auditPayloadExtras(context),
        }),
      });
    }

    return {
      success: true,
      module_id: targetId,
      enabled,
    };
  }
}
