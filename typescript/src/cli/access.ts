import { embeddedScope } from "./embedded-scope.js";
/** Caller assertions and access checks shared by CLI dispatch paths. */

import { ACLDeniedError, Context, createIdentity, type CancelToken } from "apcore-js";
import type { ACL } from "../config/acl.js";

/**
 * The identity asserted on the command line via `--identity-id`,
 * `--identity-type` and `--role`.
 *
 * These are UNAUTHENTICATED assertions (FE-14 §7.1). They make a rule set
 * evaluable locally; they are not a deployment's access control. A rule
 * granting on `roles: [admin]` is trivially satisfied by anyone who can run
 * the binary.
 */
export interface CliIdentitySpec {
  id?: string;
  type?: string;
  roles?: string[];
}

/**
 * Default `Identity.id` when `--identity-type` / `--role` are given without
 * `--identity-id`. `Identity` requires an id, and this is the synthetic
 * principal standing in for "whoever ran the binary".
 *
 * The `@` prefix follows apcore's convention for synthetic principals
 * (`@external`, `@system`), so it cannot be confused with a real user whose id
 * is literally `cli`. It carries no privilege of its own. Normative and
 * identical across the three SDKs — Python and Rust export the same value
 * under the same name.
 */
export const DEFAULT_IDENTITY_ID = "@cli";

/** Default `Identity.type` (FE-14 §4.3). */
export const DEFAULT_CLI_IDENTITY_TYPE = "user";

/**
 * The identity flags' Commander declarations, shared verbatim between the root
 * program and `apcli acl check` (FE-14 §4.3, §4.5).
 *
 * `acl check` carries its own copies so `apcli acl check --role admin db.read`
 * works — Commander does not accept a root option after a subcommand — and the
 * same flag must not read two ways inside one CLI. Defining each flag and its
 * help text ONCE is what makes that structural rather than a convention two
 * files have to keep agreeing on.
 *
 * §7.1 requires every one of these to carry the assertion warning: a rule set
 * granting on `roles: [admin]` is trivially satisfied by anyone who can run
 * the binary.
 */
export const IDENTITY_FLAGS = {
  id: {
    flags: "--identity-id <id>",
    description:
      "Assert Identity.id for ACL conditions. Unauthenticated assertion, not authentication.",
  },
  type: {
    flags: "--identity-type <type>",
    description:
      "Assert Identity.type for ACL conditions (default: user). Unauthenticated assertion, not authentication.",
  },
  role: {
    flags: "--role <role>",
    description:
      "Assert an Identity role for ACL conditions. Repeatable. Unauthenticated assertion, not authentication.",
  },
} as const;

/** Commander's collector for the repeatable `--role` flag. */
export function collectRole(value: string, previous: string[]): string[] {
  return previous.concat([value]);
}

let _cliIdentity: CliIdentitySpec | null = null;

/**
 * Record the identity asserted by the global identity flags.
 *
 * Pass `null` (or a spec with no fields set) to clear it — when none of the
 * three flags is given no `Identity` is constructed at all, and conditional
 * rules keyed on `roles` / `identity_types` simply do not match, with apcore's
 * once-per-rule "no context" warning (FE-14 §4.3).
 */
export function setCliIdentity(spec: CliIdentitySpec | null): void {
  const scope = embeddedScope.getStore();
  if (
    spec == null ||
    (spec.id === undefined &&
      spec.type === undefined &&
      (spec.roles === undefined || spec.roles.length === 0))
  ) {
    if (scope) scope.identity = null;
    else _cliIdentity = null;
    return;
  }
  if (scope) scope.identity = spec;
  else _cliIdentity = spec;
}

/** The identity spec currently asserted by the global flags, if any. */
export function getCliIdentity(): CliIdentitySpec | null {
  const scope = embeddedScope.getStore();
  return scope ? scope.identity : _cliIdentity;
}

/**
 * Build a `Context` carrying the asserted identity, or `undefined` when no
 * identity flag was given.
 *
 * `Context.callerId` is NEVER set here. apcore makes it settable only by
 * `Context.child()`, so a top-level CLI invocation is always the effective
 * caller `@external` — and a flag that forged it would let any user assume any
 * module's identity (FE-14 §7.2).
 */
export function buildCliContext(
  spec: CliIdentitySpec | null = getCliIdentity(),
  cancelToken: CancelToken | null = null,
): Context | undefined {
  if (spec == null) return cancelToken ? Context.create(null, null, cancelToken) : undefined;
  try {
    const identity = createIdentity(
      spec.id ?? DEFAULT_IDENTITY_ID,
      spec.type ?? DEFAULT_CLI_IDENTITY_TYPE,
      spec.roles ?? [],
    );
    return Context.create(identity, null, cancelToken);
  } catch {
    // A Context we cannot build is not worth aborting a call over — the
    // conditional rules simply stay unmatched, exactly as if no flag was given.
    return cancelToken ? Context.create(null, null, cancelToken) : undefined;
  }
}

// ---------------------------------------------------------------------------
// Strategy-bypass warning (FE-14 §6.2)
// ---------------------------------------------------------------------------

/**
 * Strategies whose pipeline omits the `acl_check` step. Bypassing a
 * *configured* ACL is a materially different event from running with no rules
 * at all, which is why the warning names the strategy and says "configured".
 */
const ACL_BYPASSING_STRATEGIES: ReadonlySet<string> = new Set([
  "internal",
  "testing",
  "minimal",
]);

/**
 * The ACL attached to the CLI's executor, or `null` when none is configured.
 *
 * Held here, not only on the executor, because §4.10's delegated execution
 * paths need to reach an access decision in the PARENT process — before they
 * hand a call to something that carries no ACL at all.
 */
let _attachedAcl: ACL | null = null;

/** Record the ACL attached to the CLI's executor (`null` clears it). */
export function setAttachedAcl(acl: ACL | null): void {
  _attachedAcl = acl;
}

/** The attached ACL, or `null` when enforcement is not configured. */
export function getAttachedAcl(): ACL | null {
  return _attachedAcl;
}

/** Whether an ACL is attached to the CLI's executor. */
export function isAclAttached(): boolean {
  return _attachedAcl !== null;
}

/**
 * Emit the FE-14 §6.2 banner when the selected strategy removes the ACL gate
 * while an ACL is actually attached. Silent when no ACL is configured — there
 * is nothing to bypass.
 */
export function warnStrategyBypassesAcl(strategy?: string | null): void {
  if (_attachedAcl === null) return;
  if (typeof strategy !== "string" || !ACL_BYPASSING_STRATEGIES.has(strategy)) return;
  process.stderr.write(
    `⚠ Using '${strategy}' strategy — the configured ACL is not enforced.\n`,
  );
}

/**
 * Build the §6.1.8 governance projection of an argument map.
 *
 * apcore computes this internally at pipeline Step 3 and hands it to the ACL
 * check at Step 4, but does not export the builder, so the CLI mirrors it. It
 * carries the argument KEY SET and each key's JSON type name, and never a
 * value — a projection that cannot hold a value cannot leak one.
 */
export function governanceProjection(args: Record<string, unknown> | null | undefined): {
  keys: string[];
  types: Record<string, string>;
} {
  const keys: string[] = [];
  const types: Record<string, string> = {};
  for (const [key, value] of Object.entries(args ?? {})) {
    // A protocol-level key, not caller input (PROTOCOL_SPEC §7.4).
    if (key === "_approval_token") continue;
    keys.push(key);
    types[key] = value === null ? "null" : Array.isArray(value) ? "array" : typeof value;
  }
  return { keys, types };
}

/**
 * Reach an access decision for a call the CLI is about to hand to an execution
 * path that does NOT carry the attached ACL (FE-14 §4.10).
 *
 * Attaching an ACL to the executor gates the calls that go *through that
 * executor*, and nothing else. `--sandbox` re-execs into a child that builds a
 * fresh `Registry` + `Executor` from `APCORE_EXTENSIONS_ROOT`, so without this
 * the ACL is silently and completely bypassed — a **security** flag switching
 * off access control, which inverts the user's intent.
 *
 * The decision is made HERE, in the parent, which already holds the ACL: one
 * enforcement point rather than one per execution mechanism. The child
 * re-loading the ACL is explicitly NOT the control — the sandbox forwards a
 * narrow environment allowlist by design, so a child's view of `acl.root` is
 * neither guaranteed nor trustworthy as a gate.
 *
 * The caller is always `@external`: a real invocation never forges a caller
 * (§7.2), exactly as on the in-process path.
 *
 * @returns whether the matched rule requires the call to be put to a human.
 *   That requirement composes with the module's own annotation before the
 *   CLI's approval gate runs, or the same rule would demand a human on one
 *   path and not the other.
 * @throws {ACLDeniedError} when the rule set denies the call. Carries
 *   `code: "ACL_DENIED"`, so the CLI's existing cascade exits 77.
 */
export function assertDelegatedAccess(
  moduleId: string,
  inputData?: Record<string, unknown> | null,
): boolean {
  const acl = _attachedAcl;
  // No ACL configured is not a denial — enforcement is on only when
  // configured, and every project without an `acl/` directory must behave
  // exactly as it did before (§4.2, §7.4).
  if (acl === null) return false;

  // A Context is ALWAYS supplied, even when no identity flag was given.
  // §6.5 makes a conditional rule non-matching when the call supplies none,
  // and apcore's pipeline creates one at Step 1 for every real call — so
  // passing `null` here would leave every conditional rule inert on this path
  // while it fires on the in-process one. That is the same class of silent
  // bypass §4.10 exists to close, one level down.
  //
  // (`apcli acl check` deliberately does the opposite: it SIMULATES a call,
  // and a flagless simulation is honestly context-free. Here the call is real.)
  const decision = acl.checkAccess(
    DELEGATED_CALLER,
    moduleId,
    buildCliContext() ?? Context.create(null),
    { arguments: governanceProjection(inputData) },
  );

  if (decision.access === "deny") {
    throw new ACLDeniedError(DELEGATED_CALLER, moduleId);
  }
  return decision.approvalRequired;
}

/** The caller a real invocation presents. Never forged (FE-14 §7.2). */
const DELEGATED_CALLER = "@external";
