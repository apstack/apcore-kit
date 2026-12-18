import { ConfigError } from './errors.js';

/** Structured record of an ACL check decision. */
export interface AuditEntry {
  readonly timestamp: string; // ISO 8601
  readonly callerId: string;
  readonly targetId: string;
  readonly decision: string; // "allow" or "deny"
  readonly reason: string; // "rule_match", "default_effect", "no_rules"
  readonly matchedRule: string | null; // Rule description
  readonly matchedRuleIndex: number | null;
  readonly identityType: string | null;
  readonly actorId?: string;
  readonly subjectId?: string;
  readonly delegationDepth?: number;
  readonly roles: readonly string[];
  readonly callDepth: number | null;
  readonly traceId: string | null;
  /** Error message from a condition handler that threw during evaluation, if any.
   *  Cross-language parity with apcore-python AuditEntry.handler_error (sync A-D-024). */
  readonly handlerError: string | null;
  /**
   * Whether the matched rule required this call to be put to a human
   * (PROTOCOL_SPEC §6.3.1, §6.1.6). `false` when no rule matched or the
   * matched rule required none.
   *
   * A field **beside** `decision` rather than a third `decision` value:
   * `decision` is a string downstream consumers parse, and widening it would
   * break every existing parser.
   */
  readonly approvalRequired: boolean;
}

export type AuditLogger = (entry: AuditEntry) => void;

/** The three settings of an ACL file's `audit:` block. */
export const AUDIT_FIELDS = ['enabled', 'include_denied', 'log_level'] as const;

/** The stable name the default sink emits under (§10.3's event table). */
export const AUDIT_EVENT_NAME = 'apcore.acl.audit';

export interface AuditConfig {
  enabled: boolean;
  include_denied: boolean;
  log_level: 'trace' | 'debug' | 'info' | 'warn' | 'error';
}

const AUDIT_LEVEL_METHODS: Record<string, 'debug' | 'info' | 'warn' | 'error'> = {
  trace: 'debug',
  debug: 'debug',
  info: 'info',
  warn: 'warn',
  error: 'error',
};

/**
 * The §6.3.1 record under its **wire** names (§6.3.2 requirement 2).
 *
 * §6.3.1 lets an SDK surface use idiomatic field names — this one uses
 * `callerId` — and that licence stops at the default sink. Emitting the
 * in-memory object would put `callerId` on the wire here and `caller_id` in the
 * other two SDKs, which is exactly the "three different structured records from
 * one specification" the requirement exists to prevent.
 *
 * Written out rather than derived by a camel-to-snake transformer: the thirteen
 * names ARE the contract, and a transformer hides which ones exist behind a
 * regex that would also silently invent names for any field added later.
 */
export function auditEntryToWire(entry: AuditEntry): Record<string, unknown> {
  return {
    timestamp: entry.timestamp,
    caller_id: entry.callerId,
    target_id: entry.targetId,
    decision: entry.decision,
    reason: entry.reason,
    matched_rule: entry.matchedRule,
    matched_rule_index: entry.matchedRuleIndex,
    identity_type: entry.identityType,
    ...(entry.actorId === undefined ? {} : {
      actor_id: entry.actorId, subject_id: entry.subjectId, delegation_depth: entry.delegationDepth,
    }),
    roles: entry.roles,
    call_depth: entry.callDepth,
    trace_id: entry.traceId,
    handler_error: entry.handlerError,
    approval_required: entry.approvalRequired,
  };
}

/**
 * The ONE effective sink for an ACL, per §6.3.2 requirement 1.
 *
 * Never two. A callback supplied to the constructor receives every entry and is
 * not narrowed, levelled or silenced by the `audit:` block: an API argument
 * beats configuration, and the alternative lets a file silently truncate a
 * compliance sink a developer installed deliberately. The block configures the
 * **default sink** and nothing else.
 *
 * A sink also owns its failure state. Requirement 5 suppresses diagnostics
 * after the first, scoped to one ACL instance **and one effective sink
 * configuration** — replacing the sink or reloading a configuration that
 * changes it builds a new `AuditSink`, so a new failure is never hidden behind
 * an old one.
 */
export class AuditSink {
  private _failed = false;
  private _rejectedAwaitable = false;

  constructor(
    private readonly _callback: AuditLogger | null,
    /**
     * `null` means the document declared no `audit:` block. Requirement 2:
     * DECLARATION activates the default sink, never the default value —
     * `enabled` defaults to true, so reading the merged view would switch a log
     * record per check on for every ACL file in existence.
     */
    private readonly _config: AuditConfig | null,
  ) {}

  get isActive(): boolean {
    if (this._callback !== null) return true;
    return this._config !== null && this._config.enabled;
  }

  /** Deliver one entry. NEVER throws (§6.3.2 requirement 3). */
  deliver(entry: AuditEntry): void {
    if (this._callback !== null) {
      this._deliverToCallback(entry);
      return;
    }
    if (this._config === null || !this._config.enabled) return;
    if (entry.decision === 'deny' && !this._config.include_denied) {
      // Requirement 6 — the load-time notice for this is emitted once, at load;
      // withholding here is silent by design.
      return;
    }
    this._emitDefault(entry);
  }

  private _deliverToCallback(entry: AuditEntry): void {
    let result: unknown;
    try {
      result = (this._callback as AuditLogger)(entry);
    } catch (e) {
      this._reportFailure(e);
      return;
    }
    if (typeof (result as { then?: unknown } | null)?.then === 'function') {
      // Requirement 4. An async callback's rejection surfaces after the
      // decision has been returned — outside the containment requirement 3
      // promises, and as an unhandled rejection. Treated as an invalid
      // delivery, reported once. The promise is caught so Node does not also
      // report it, which would be a second diagnostic for one cause.
      void (result as Promise<unknown>).catch(() => {});
      if (!this._rejectedAwaitable) {
        this._rejectedAwaitable = true;
        console.warn(
          `[apcore:acl] The ACL auditLogger returned a Promise. PROTOCOL_SPEC §6.3.2 ` +
            `requirement 4 requires a SYNCHRONOUS callback: an async one fails after the ` +
            `access decision has been returned, where it can no longer be contained. This ` +
            `entry was NOT delivered. Enqueue the entry inside the callback and return.`,
        );
      }
    }
  }

  /**
   * §6.3.2 requirement 2 — the default sink.
   *
   * All thirteen §6.3.1 fields go out as STRUCTURED data under their
   * `snake_case` wire names, not interpolated into the message. Without that,
   * one specification yields three different "structured records" across the
   * SDKs and nothing downstream consumes all three.
   */
  private _emitDefault(entry: AuditEntry): void {
    const method = AUDIT_LEVEL_METHODS[(this._config as AuditConfig).log_level] ?? 'info';
    try {
      console[method](AUDIT_EVENT_NAME, auditEntryToWire(entry));
    } catch (e) {
      this._reportFailure(e);
    }
  }

  private _reportFailure(e: unknown): void {
    if (this._failed) return;
    this._failed = true;
    const name = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
    console.warn(
      `[apcore:acl] ACL audit delivery failed (${name}). The access decision is ` +
        `unaffected (PROTOCOL_SPEC §6.3.2 requirement 3) — auditing is a side channel and ` +
        `does not hold a veto over access. Further failures from this sink are not ` +
        `reported; replacing the sink or reloading the ACL starts a new report.`,
    );
  }
}

/**
 * §6.3.2 requirement 1 — name EVERY field the callback overrides.
 *
 * Not only the most visible one: an operator who set `include_denied` and
 * `log_level` and hears about one of them has been told the smaller half of
 * what happened.
 */
export function warnAuditBlockOverridden(
  callback: AuditLogger | null,
  config: AuditConfig | null,
): void {
  if (callback === null || config === null) return;
  console.warn(
    `[apcore:acl] An auditLogger was supplied to this ACL, so it is the effective sink ` +
      `and the ACL file's 'audit:' block does not apply. The callback receives EVERY ` +
      `entry, allow and deny alike. These declared settings have no effect: ` +
      `${AUDIT_FIELDS.map((f) => `audit.${f}`).join(', ')} ` +
      `(PROTOCOL_SPEC §6.3.2 requirement 1).`,
  );
}


/**
 * Validate an ACL file's `audit:` block (PROTOCOL_SPEC §6.3.2 requirement 8).
 *
 * Returns `null` only when the document declares no `audit` key at all — the
 * distinction requirement 2 turns on, because `enabled` defaults to `true` and
 * reading the merged view would switch a log record per check on for every ACL
 * file in existence.
 *
 * Validates the SUBTREE only: types and unknown keys inside the block. Every
 * other unrecognised root key in an ACL file keeps being ignored.
 */
export function parseAuditBlock(data: Record<string, unknown>, yamlPath: string): AuditConfig | null {
  if (!('audit' in data)) return null;
  const raw = data['audit'];
  // Presence, not truthiness. `audit:` with nothing under it parses to null,
  // and the operator still wrote the block: a declaration with every setting
  // at its default, not an absence.
  if (raw === null || raw === undefined) {
    return { enabled: true, include_denied: true, log_level: 'info' };
  }
  if (typeof raw !== 'object' || Array.isArray(raw)) {
    throw new ConfigError(
      `${yamlPath}: 'audit' must be a mapping (PROTOCOL_SPEC §6.3.2), got ${typeof raw}`,
    );
  }
  const block = raw as Record<string, unknown>;

  const unknown = Object.keys(block)
    .filter((k) => !(AUDIT_FIELDS as readonly string[]).includes(k))
    .sort();
  if (unknown.length > 0) {
    throw new ConfigError(
      `${yamlPath}: unknown key(s) in the 'audit' block: ${unknown.join(', ')}. The block ` +
        `accepts exactly ${AUDIT_FIELDS.join(', ')} ($defs/AuditConfig in ` +
        `schemas/acl-config.schema.json).`,
    );
  }

  const config: AuditConfig = { enabled: true, include_denied: true, log_level: 'info' };
  for (const key of ['enabled', 'include_denied'] as const) {
    if (key in block) {
      if (typeof block[key] !== 'boolean') {
        throw new ConfigError(
          `${yamlPath}: 'audit.${key}' must be a boolean, got ${JSON.stringify(block[key])}`,
        );
      }
      config[key] = block[key] as boolean;
    }
  }
  if ('log_level' in block) {
    const levels = ['trace', 'debug', 'info', 'warn', 'error'];
    if (typeof block['log_level'] !== 'string' || !levels.includes(block['log_level'])) {
      throw new ConfigError(
        `${yamlPath}: 'audit.log_level' must be one of ${levels.join(', ')}, got ` +
          `${JSON.stringify(block['log_level'])}`,
      );
    }
    config.log_level = block['log_level'] as AuditConfig['log_level'];
  }

  if (!config.include_denied) {
    // §6.3.2 requirement 6 — a notice, not a refusal. It withholds the
    // security-relevant half of the record, so an operator who wrote it
    // deliberately gets told once per load rather than stopped.
    console.warn(
      `[apcore:acl] ${yamlPath} sets audit.include_denied: false, so DENIED access ` +
        `attempts will not be recorded by the default audit sink (PROTOCOL_SPEC §6.3.2 ` +
        `requirement 6). Allowed calls are still recorded. Remove the entry to restore ` +
        `denials.`,
    );
  }
  return config;
}
