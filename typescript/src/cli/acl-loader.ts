/**
 * ACL root resolution and loading (FE-14 §4.1 / §4.2).
 *
 * The CLI resolves an ACL root through the FE-07 4-tier chain and then
 * delegates the parse to apcore's `ACL.load`. It deliberately does NOT
 * reimplement YAML rule parsing: rule-key closure, `effect` / `approval` enum
 * closure and pattern-array arity are apcore's contract and are conformance
 * tested there (FE-14 §4.2).
 *
 * The missing-path invariant (PROTOCOL_SPEC §6.1, FE-14 §4.2 step 1) is
 * load-bearing: a resolved path that does not exist attaches NOTHING. It must
 * never synthesize an empty ACL, because an empty ACL with
 * `default_effect: deny` denies every call in every project that has no
 * `acl/` directory.
 */

import * as fs from "node:fs";
import * as path from "node:path";
import { ACL, type AuditEntry, type AuditLogger as AclAuditCallback } from "../config/index.js";
import { ConfigResolver, DEFAULTS } from "./config.js";
import { EXIT_CODES } from "./errors.js";
import { exitWith } from "./exit.js";
import { info as logInfo } from "./logger.js";
import { getAuditLogger, type AclAuditRecord } from "./security/audit.js";

/** The conventional file name inside an ACL directory (apcore `ACL.discover`). */
export const GLOBAL_ACL_FILENAME = "global_acl.yaml";

/**
 * Resolve the ACL root through the FE-07 4-tier chain (FE-14 §4.1).
 *
 * | Tier | Source                                    |
 * |------|-------------------------------------------|
 * | 1    | `createCli({ acl })` / `--acl PATH`       |
 * | 2    | `APCORE_ACL_ROOT`                         |
 * | 3    | `acl.root` in `apcore.yaml`               |
 * | 4    | `./acl` (only when it exists)             |
 *
 * Tier 2 is apcore-prefixed rather than `APCORE_CLI_`-prefixed because
 * `acl.root` is an apcore-owned config key — the same precedent
 * `extensions.root` / `APCORE_EXTENSIONS_ROOT` already sets.
 *
 * Never throws: an unresolvable root is reported as `null`.
 */
export function resolveAclRoot(
  config: ConfigResolver,
  cliFlag?: string | null,
): string | null {
  // Tier 1 — explicit flag / create_cli argument.
  if (typeof cliFlag === "string" && cliFlag !== "") {
    return cliFlag;
  }

  // Tier 2 — apcore-owned env var.
  const env = process.env.APCORE_ACL_ROOT;
  if (env !== undefined && env !== "") {
    return env;
  }

  // Tier 3 — `acl.root` in apcore.yaml. `resolveObject` walks the raw yaml
  // tree, so it reports "absent" distinctly from the tier-4 default that
  // `resolve()` would fold in.
  let fileValue: unknown = null;
  try {
    fileValue = config.resolveObject("acl.root");
  } catch {
    fileValue = null;
  }
  if (typeof fileValue === "string" && fileValue !== "") {
    return fileValue;
  }

  // Tier 4 — the documented default, but only when it actually exists.
  // Returning "./acl" unconditionally would make every caller re-implement
  // the existence probe, and the missing-path invariant is exactly what this
  // tier is about.
  const fallback = (DEFAULTS["acl.root"] as string | undefined) ?? "./acl";
  try {
    return fs.existsSync(fallback) ? fallback : null;
  } catch {
    return null;
  }
}

/**
 * The file `loadCliAcl` last read, or `null` when nothing was loaded.
 *
 * `ACL` keeps its source path private, and `apcli acl list` / `status` have to
 * name the file they are reporting on, so the resolved path is recorded here
 * at load time.
 */
let _lastAclSource: string | null = null;

/** Path of the ACL document most recently loaded by {@link loadCliAcl}. */
export function getAclSource(): string | null {
  return _lastAclSource;
}

// ---------------------------------------------------------------------------
// Audit wiring (FE-14 §4.8)
// ---------------------------------------------------------------------------

/** Environment override for `acl.audit.enabled` (FE-14 §5). */
export const ACL_AUDIT_ENABLED_ENV = "APCORE_ACL_AUDIT_ENABLED";

/** Environment override for `acl.audit.include_denied` (FE-14 §5). */
export const ACL_AUDIT_INCLUDE_DENIED_ENV = "APCORE_ACL_AUDIT_INCLUDE_DENIED";

/** Truthy / falsy spellings accepted from the environment, case-insensitive. */
const TRUE_WORDS: ReadonlySet<string> = new Set(["1", "true", "yes", "on"]);
const FALSE_WORDS: ReadonlySet<string> = new Set(["0", "false", "no", "off"]);

/**
 * Coerce a config value to a boolean. YAML and DEFAULTS already give a real
 * boolean; the environment can only give a string. An unrecognized value falls
 * back to the default rather than being read as `false` — a typo in
 * `APCORE_ACL_AUDIT_ENABLED` must not silently switch auditing off.
 */
function asBool(value: unknown, fallback: boolean): boolean {
  if (typeof value === "boolean") return value;
  if (typeof value === "string") {
    const normalized = value.trim().toLowerCase();
    if (TRUE_WORDS.has(normalized)) return true;
    if (FALSE_WORDS.has(normalized)) return false;
  }
  return fallback;
}

function auditFlag(
  config: ConfigResolver | null | undefined,
  key: string,
  envVar: string,
): boolean {
  const fallback = DEFAULTS[key] !== false;
  let raw: unknown;
  try {
    raw = (config ?? new ConfigResolver()).resolve(key, undefined, envVar);
  } catch {
    // A config file we cannot read is not a reason to change the audit
    // posture: fall back to the env var, then to the default.
    raw = process.env[envVar];
  }
  return asBool(raw, fallback);
}

/** Whether ACL decisions are written to the FE-05 audit log (FE-14 §5). */
export function aclAuditEnabled(config?: ConfigResolver | null): boolean {
  return auditFlag(config, "acl.audit.enabled", ACL_AUDIT_ENABLED_ENV);
}

/**
 * Whether **denied** decisions are written (FE-14 §5).
 *
 * apcore's own meaning ("Whether to log denied access attempts"), not an
 * inverted one: `false` suppresses deny entries and keeps every allow entry.
 */
export function aclAuditIncludeDenied(config?: ConfigResolver | null): boolean {
  return auditFlag(
    config,
    "acl.audit.include_denied",
    ACL_AUDIT_INCLUDE_DENIED_ENV,
  );
}

/**
 * Adapt one apcore `AuditEntry` to the `snake_case` wire form FE-05 writes.
 *
 * All 13 fields are carried verbatim — `handler_error` and `approval_required`
 * included — because `~/.apcore-cli/audit.jsonl` is read by tooling that is not
 * this SDK. apcore-js surfaces the entry camelCased while apcore-python surfaces
 * it snake_cased, so both spellings are accepted on the way in and exactly one
 * comes out: a line written by the TypeScript CLI must be byte-comparable with
 * the Python and Rust ones.
 */
export function toAclAuditRecord(entry: AuditEntry): AclAuditRecord {
  const raw = entry as unknown as Record<string, unknown>;
  const read = (camel: string, snake: string): unknown =>
    raw[camel] !== undefined ? raw[camel] : raw[snake];

  const str = (value: unknown): string | null =>
    typeof value === "string" ? value : null;
  const num = (value: unknown): number | null =>
    typeof value === "number" ? value : null;

  return {
    timestamp: str(raw.timestamp) ?? new Date().toISOString(),
    caller_id: str(read("callerId", "caller_id")) ?? "",
    target_id: str(read("targetId", "target_id")) ?? "",
    decision: str(raw.decision) ?? "",
    reason: str(raw.reason) ?? "",
    matched_rule: str(read("matchedRule", "matched_rule")),
    matched_rule_index: num(read("matchedRuleIndex", "matched_rule_index")),
    identity_type: str(read("identityType", "identity_type")),
    roles: Array.isArray(raw.roles) ? raw.roles.map(String) : [],
    call_depth: num(read("callDepth", "call_depth")),
    trace_id: str(read("traceId", "trace_id")),
    handler_error: str(read("handlerError", "handler_error")),
    approval_required: read("approvalRequired", "approval_required") === true,
  };
}

/**
 * The callback handed to `new ACL(...)` — apcore emits exactly one entry per
 * `checkAccess()` call and this is what turns it into an audit-log line.
 *
 * The FE-05 logger is looked up per call rather than captured, so an ACL built
 * before `setAuditLogger()` runs still logs, and one built in a process that
 * never installed a logger simply writes nothing.
 */
export function createAclAuditCallback(includeDenied: boolean): AclAuditCallback {
  return (entry: AuditEntry): void => {
    try {
      const record = toAclAuditRecord(entry);
      // §4.8: `include_denied` suppresses DENY entries only. Allow entries are
      // still written — this is apcore's key, not an inverted CLI one.
      if (!includeDenied && record.decision === "deny") return;
      getAuditLogger()?.logAclDecision(record);
    } catch {
      // An audit failure MUST NOT change an access decision: this callback runs
      // inside `checkAccess`, so a throw here would turn a logging fault into a
      // failed call. Write errors are already warned about once by AuditLogger.
    }
  };
}

/**
 * Load an ACL from a resolved root (FE-14 §4.2).
 *
 * Applies exactly the directory convention apcore's `ACL.discover` documents:
 *
 * 1. Path does not exist        → attach nothing, return `null`.
 * 2. Path is a directory        → load `<root>/global_acl.yaml`; absent → `null`.
 * 3. Path is a file             → load it directly.
 *
 * On success the FE-14 §4.8 audit callback is passed straight to `ACL.load`
 * unless `acl.audit.enabled` is false — no rebuild either way, so `reload()`
 * stays available on the returned ACL regardless of the auditing setting.
 *
 * @throws Whatever `ACL.load` raises — `ConfigNotFoundError` (the path vanished
 *   between resolve and load) or `ACLRuleError` (structurally invalid
 *   document). Both map to exit 47; see `exitCodeForError`.
 */
export function loadCliAcl(root: string, config?: ConfigResolver | null): ACL | null {
  _lastAclSource = null;

  let stat: fs.Stats;
  try {
    stat = fs.statSync(root);
  } catch {
    // Missing path — the hard invariant. No enforcement, no synthesized ACL.
    return null;
  }

  let target = root;
  if (stat.isDirectory()) {
    target = path.join(root, GLOBAL_ACL_FILENAME);
    if (!fs.existsSync(target)) {
      return null;
    }
  }

  // Recorded BEFORE the parse so a failed load can name the file it tried
  // rather than the (possibly directory) root the user configured.
  _lastAclSource = target;
  const auditCallback = aclAuditEnabled(config)
    ? createAclAuditCallback(aclAuditIncludeDenied(config))
    : undefined;
  return ACL.load(target, auditCallback);
}

/**
 * Resolve + load + attach the CLI's ACL, mapping every failure onto the
 * documented exit codes (FE-14 §6).
 *
 * Returns the loaded ACL and the file it came from. `[null, null]` means "no
 * enforcement", which is silent and successful.
 */
export function loadAclOrExit(
  root: string,
  config?: ConfigResolver | null,
): [ACL | null, string | null] {
  try {
    const acl = loadCliAcl(root, config);
    return [acl, acl ? getAclSource() : null];
  } catch (err) {
    const code = (err as { code?: unknown } | null)?.code;
    const detail = err instanceof Error ? err.message : String(err);
    const named = getAclSource() ?? root;
    if (code === "CONFIG_NOT_FOUND") {
      process.stderr.write(`Error: ACL file not found: ${named}\n`);
    } else {
      process.stderr.write(`Error: Invalid ACL configuration in ${named}: ${detail}\n`);
    }
    // 47 — the rule set could not be READ. Not 77: that stays reserved for a
    // real access decision (FE-14 §6.1).
    exitWith(EXIT_CODES.ACL_RULE_ERROR);
  }
}

/**
 * Note the "no enforcement" outcome (FE-14 §6, row 1). Silent above
 * `--log-level INFO` — a project with no `acl/` directory is the normal case,
 * not a fault.
 */
export function noteNoAclConfigured(root: string | null): void {
  logInfo(
    root === null
      ? "No ACL root resolved — access control is not enforced."
      : `No ACL loaded from '${root}' — access control is not enforced.`,
  );
}

// ---------------------------------------------------------------------------
// §4.10 — gating the execution paths that carry no ACL
// ---------------------------------------------------------------------------

export * from "./access.js";
