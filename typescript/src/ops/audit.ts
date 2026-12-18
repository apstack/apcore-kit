/**
 * Audit trail store for `apcore-kit/ops` system control modules.
 */

export interface AuditEntry {
  readonly timestamp: string;
  readonly action: "update_config" | "reload_module" | "toggle_feature" | string;
  readonly targetModuleId: string;
  readonly actorId: string;
  readonly actorType: string;
  readonly traceId: string;
  readonly change: Readonly<Record<string, unknown>>;
  readonly correlationId: string;
}

export interface AuditQueryFilter {
  moduleId?: string;
  actorId?: string;
  since?: string;
}

export interface AuditStore {
  append(entry: AuditEntry): void;
  query(filter?: AuditQueryFilter): AuditEntry[];
}

export class InMemoryAuditStore implements AuditStore {
  private readonly _entries: AuditEntry[] = [];

  append(entry: AuditEntry): void {
    this._entries.push(entry);
  }

  query(filter: AuditQueryFilter = {}): AuditEntry[] {
    let out = [...this._entries];
    if (filter.moduleId !== undefined) {
      out = out.filter((e) => e.targetModuleId === filter.moduleId);
    }
    if (filter.actorId !== undefined) {
      out = out.filter((e) => e.actorId === filter.actorId);
    }
    if (filter.since !== undefined) {
      const sinceMs = Date.parse(filter.since);
      out = out.filter((e) => Date.parse(e.timestamp) >= sinceMs);
    }
    return out;
  }
}
