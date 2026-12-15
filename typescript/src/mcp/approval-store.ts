/**
 * ApprovalStore: pluggable persistence interface for Phase B approval polling.
 *
 * Users supply a concrete implementation (Redis, DB, etc.).
 * InMemoryApprovalStore is provided for testing and local development only —
 * it does NOT survive process restarts and is not suitable for production.
 */

import { timingSafeEqual } from "node:crypto";
import { approvalBindingsEqual, type ApprovalBinding } from "apcore-js";
import type { ApprovalAuditCoordinator } from "apcore-js/core";

export interface ApprovalRecord {
  status: "pending" | "approved" | "rejected";
  moduleId: string;
  reason: string | null;
  createdAt: number;       // Date.now() ms
  resolvedAt: number | null;
}

export interface ApprovalPrincipal {
  readonly type: string;
  readonly id: string;
  readonly authorityKey?: string;
}

export interface ApprovalScope {
  readonly principal: ApprovalPrincipal | null;
  readonly callerId: string | null;
  readonly moduleId: string;
  readonly argumentsDigest: string;
  readonly binding: ApprovalBinding;
}

/** Pluggable storage for Phase B approval state. */
export interface ApprovalStore {
  /** The scoped methods compare authority as well as the legacy principal. */
  readonly supportsAuthorityScope?: boolean;
  savePending(approvalId: string, moduleId: string, arguments_: Record<string, unknown>): Promise<void>;
  getResult(approvalId: string): Promise<ApprovalRecord | null>;
  resolve(approvalId: string, options: { approved: boolean; reason?: string }): Promise<boolean>;
  /** Persist a public ID and SHA-256 credential verifier with the invocation scope. */
  saveScopedPending?(approvalId: string, verifier: string, scope: ApprovalScope, auditAttemptId?: string): Promise<void>;
  confirmApprovalAudit?: ApprovalAuditCoordinator["confirmApprovalAudit"];
  /** Read only a live record owned by this trusted principal. */
  getScopedResult?(approvalId: string, principal: ApprovalPrincipal | null): Promise<ApprovalRecord | null>;
  /** Check the complete binding and verifier without consuming the credential. */
  verifyGoverned?(approvalId: string, verifier: string, binding: ApprovalBinding): Promise<boolean>;
  /** Check the complete binding and atomically consume a single-use credential. */
  consumeGoverned?(approvalId: string, verifier: string, binding: ApprovalBinding): Promise<boolean>;
  /**
   * Optional lifecycle hook. When present, serve()/asyncServe()/APCoreMCP call
   * it before the transport binds so the store can spin up background work
   * (e.g. InMemoryApprovalStore's sweep timer). Duck-typed everywhere it is
   * invoked, so implementations may omit it.
   */
  start?(): void;
  /**
   * Optional lifecycle hook. Called on shutdown / close() to release any
   * background resources (timers, connections). Duck-typed at every call site.
   */
  stop?(): void;
}

type GovernedMethods = "saveScopedPending" | "getScopedResult" | "verifyGoverned" | "consumeGoverned";
export type GovernedApprovalStore = ApprovalStore & Required<Pick<ApprovalStore, GovernedMethods>>;

export function supportsGovernedApprovalStore(store: ApprovalStore): store is GovernedApprovalStore {
  return typeof store.saveScopedPending === "function" && typeof store.getScopedResult === "function" &&
    typeof store.verifyGoverned === "function" && typeof store.consumeGoverned === "function";
}

interface InternalRecord extends ApprovalRecord {
  expiresAt: number;
  timer: ReturnType<typeof setTimeout>;
  scope?: ApprovalScope;
  verifier?: Buffer;
  auditAttemptId?: string;
  auditConfirmation?: { auditId: string; receipt: string | null | undefined };
}

function samePrincipal(left: ApprovalPrincipal | null, right: ApprovalPrincipal | null): boolean {
  return left === null || right === null ? left === right :
    left.type === right.type && left.id === right.id && left.authorityKey === right.authorityKey;
}


function publicRecord({ status, moduleId, reason, createdAt, resolvedAt }: InternalRecord): ApprovalRecord {
  return { status, moduleId, reason, createdAt, resolvedAt };
}

/**
 * In-process store for testing and local development. State is not shared
 * between processes and lasts only until restart.
 */
export class InMemoryApprovalStore implements GovernedApprovalStore {
  readonly supportsAuthorityScope = true;

  private readonly resolvedTtlMs: number;
  private readonly pendingTtlMs: number;
  private readonly sweepIntervalMs: number;
  private readonly maxRecords: number;

  private records = new Map<string, InternalRecord>();
  private readonly revocationEpochs = new Map<string, number>();
  private resolvers = new Map<string, (record: ApprovalRecord | null) => void>();
  private sweepTimer: ReturnType<typeof setInterval> | null = null;

  constructor(options: {
    resolvedTtlMs?: number;
    pendingTtlMs?: number;
    sweepIntervalMs?: number;
    maxRecords?: number;
  } = {}) {
    this.resolvedTtlMs = options.resolvedTtlMs ?? 120_000;
    this.pendingTtlMs = options.pendingTtlMs ?? 3_600_000;
    this.sweepIntervalMs = options.sweepIntervalMs ?? 300_000;
    this.maxRecords = options.maxRecords ?? 10_000;
  }

  /** Advance the epoch for a trusted partition in this store. */
  bumpRevocationEpoch(partitionId: string): number {
    const epoch = (this.revocationEpochs.get(partitionId) ?? 0) + 1;
    if (!Number.isSafeInteger(epoch)) throw new RangeError("Approval revocation epoch exhausted");
    this.revocationEpochs.set(partitionId, epoch);
    return epoch;
  }

  start(): void {
    if (this.sweepTimer !== null) return;
    this.sweepTimer = setInterval(() => this.sweep(), this.sweepIntervalMs);
    if (typeof this.sweepTimer === "object" && this.sweepTimer !== null && "unref" in this.sweepTimer) {
      (this.sweepTimer as { unref(): void }).unref(); // don't block process exit
    }
  }

  stop(): void {
    if (this.sweepTimer !== null) {
      clearInterval(this.sweepTimer);
      this.sweepTimer = null;
    }
  }

  async savePending(approvalId: string, moduleId: string, _arguments: Record<string, unknown>): Promise<void> {
    this.insertPending(approvalId, moduleId);
  }

  async saveScopedPending(approvalId: string, verifier: string, scope: ApprovalScope, auditAttemptId?: string): Promise<void> {
    if (!/^[0-9a-f]{64}$/.test(verifier)) throw new Error("Invalid approval verifier");
    if (!scope.binding || scope.binding.resolvedModuleId !== scope.moduleId ||
        scope.binding.callerId !== scope.callerId || scope.binding.canonicalArgsDigest !== scope.argumentsDigest) {
      throw new Error("Invalid governed approval binding");
    }
    const storedScope = {
      ...scope,
      principal: scope.principal === null ? null : { ...scope.principal },
      binding: { ...scope.binding },
    };
    this.insertPending(approvalId, scope.moduleId, storedScope, Buffer.from(verifier, "hex"), auditAttemptId);
  }

  async confirmApprovalAudit(approvalId: string, attemptId: string, auditId: string, receipt?: string | null) {
    const record = this.records.get(approvalId);
    const existing = record?.auditConfirmation;
    if (!record || record.expiresAt <= Date.now() || record.auditAttemptId !== attemptId ||
        (existing && (existing.auditId !== auditId || existing.receipt !== receipt))) {
      return { confirmed: false, gateState: "failed" as const };
    }
    record.auditConfirmation = { auditId, receipt };
    return { confirmed: true, gateState: "confirmed" as const };
  }

  private insertPending(approvalId: string, moduleId: string, scope?: ApprovalScope, verifier?: Buffer, auditAttemptId?: string): void {
    const existing = this.liveRecord(approvalId);
    if (existing && (existing.scope || scope)) throw new Error("Approval record already exists");
    if (existing) this.deleteRecord(approvalId);
    if (this.records.size >= this.maxRecords) {
      this.sweep();
      if (this.records.size >= this.maxRecords) this.evictOldestPending();
      if (this.records.size >= this.maxRecords) throw new Error("Approval store capacity reached");
    }
    const createdAt = Date.now();
    const expiresAt = createdAt + this.pendingTtlMs;
    this.records.set(approvalId, {
      status: "pending",
      moduleId,
      reason: null,
      createdAt,
      resolvedAt: null,
      expiresAt,
      timer: this.scheduleExpiry(approvalId, expiresAt),
      scope,
      verifier,
      auditAttemptId,
    });
  }

  async getResult(approvalId: string): Promise<ApprovalRecord | null> {
    const record = this.liveRecord(approvalId);
    return record ? publicRecord(record) : null;
  }

  async getScopedResult(approvalId: string, principal: ApprovalPrincipal | null): Promise<ApprovalRecord | null> {
    const record = this.liveRecord(approvalId);
    return record?.scope && samePrincipal(record.scope.principal, principal) ? publicRecord(record) : null;
  }

  async verifyGoverned(approvalId: string, verifier: string, binding: ApprovalBinding): Promise<boolean> {
    return this.matchGoverned(approvalId, verifier, binding) !== undefined;
  }

  async consumeGoverned(approvalId: string, verifier: string, binding: ApprovalBinding): Promise<boolean> {
    const record = this.matchGoverned(approvalId, verifier, binding);
    if (!record) return false;
    delete record.verifier;
    return true;
  }

  private matchGoverned(approvalId: string, verifier: string, binding: ApprovalBinding): InternalRecord | undefined {
    const scope = binding.scope;
    if (!scope || scope.revocationEpoch !== (this.revocationEpochs.get(scope.partitionId) ?? 0)) return undefined;
    const record = this.records.get(approvalId);
    if (!record || record.status !== "approved" || record.expiresAt <= Date.now() ||
        (record.auditAttemptId !== undefined && !record.auditConfirmation) ||
        !record.scope?.binding || !record.verifier || !/^[0-9a-f]{64}$/.test(verifier) ||
        !timingSafeEqual(record.verifier, Buffer.from(verifier, "hex")) ||
        !approvalBindingsEqual(record.scope.binding, binding)) return undefined;
    return record;
  }

  async resolve(approvalId: string, options: { approved: boolean; reason?: string }): Promise<boolean> {
    const record = this.liveRecord(approvalId);
    if (!record || record.status !== "pending") return false;

    record.status = options.approved ? "approved" : "rejected";
    record.reason = options.reason ?? null;
    record.resolvedAt = Date.now();
    record.expiresAt = Math.min(record.expiresAt, record.resolvedAt + this.resolvedTtlMs);
    clearTimeout(record.timer);
    record.timer = this.scheduleExpiry(approvalId, record.expiresAt);
    this.resolvers.get(approvalId)?.(publicRecord(record));
    this.resolvers.delete(approvalId);
    return true;
  }

  /** Wait until resolved or timeout. Helper for tests. */
  async waitForResolution(approvalId: string, timeoutMs = 300_000): Promise<ApprovalRecord | null> {
    const record = this.liveRecord(approvalId);
    if (!record) return null;
    if (record.status !== "pending") return publicRecord(record);

    return new Promise<ApprovalRecord | null>((resolve) => {
      const timer = setTimeout(() => {
        this.resolvers.delete(approvalId);
        const current = this.liveRecord(approvalId);
        resolve(current ? publicRecord(current) : null);
      }, timeoutMs);
      this.resolvers.set(approvalId, (resolved) => {
        clearTimeout(timer);
        resolve(resolved);
      });
    });
  }

  private liveRecord(approvalId: string, now = Date.now()): InternalRecord | undefined {
    const record = this.records.get(approvalId);
    if (record && now >= record.expiresAt) {
      this.deleteRecord(approvalId);
      return undefined;
    }
    return record;
  }

  private scheduleExpiry(approvalId: string, expiresAt: number): ReturnType<typeof setTimeout> {
    const timer = setTimeout(() => this.liveRecord(approvalId), Math.max(0, expiresAt - Date.now()));
    timer.unref?.();
    return timer;
  }

  private deleteRecord(approvalId: string): void {
    const record = this.records.get(approvalId);
    if (record) clearTimeout(record.timer);
    this.records.delete(approvalId);
    this.resolvers.get(approvalId)?.(null);
    this.resolvers.delete(approvalId);
  }

  private evictOldestPending(): void {
    for (const [id, record] of this.records) {
      if (record.status === "pending") {
        this.deleteRecord(id);
        return;
      }
    }
  }

  private sweep(): void {
    const now = Date.now();
    for (const id of this.records.keys()) this.liveRecord(id, now);
  }
}
