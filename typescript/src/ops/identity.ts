/**
 * Contextual identity extraction & credential-safe redaction for ops audit events.
 *
 * Enforces D-93 (bare-substring redaction) and D-118 (omitting empty roles arrays).
 */

import type { Context, Identity } from "apcore-js";

const IDENTITY_SENSITIVE_SUBSTRINGS: readonly string[] = Object.freeze([
  "token",
  "secret",
  "password",
  "passwd",
  "key",
  "auth",
  "credential",
  "cookie",
  "session",
  "bearer",
]);

const IDENTITY_REDACTED_TOKEN = "<redacted>";

const IDENTITY_RESERVED_KEYS = new Set([
  "id",
  "type",
  "roles",
  "actor_id",
  "subject_id",
  "delegation_depth",
  "issuer",
  "scopes",
  "on_behalf_of",
]);

export function extractCallerId(context?: Context | null): string {
  const caller = context?.callerId;
  if (typeof caller === "string" && caller) return caller;
  const identityId = context?.identity?.id;
  if (typeof identityId === "string" && identityId) return identityId;
  return "@external";
}

export function extractActorId(context?: Context | null): string {
  return context?.identity?.id || extractCallerId(context);
}

function redactIdentityAttr(name: string, value: unknown): unknown {
  const lower = name.toLowerCase();
  for (const sub of IDENTITY_SENSITIVE_SUBSTRINGS) {
    if (lower.includes(sub)) return IDENTITY_REDACTED_TOKEN;
  }
  return value;
}

function redactNested(value: unknown, seen: Set<object>): unknown {
  if (value === null || typeof value !== "object") return value;
  if (seen.has(value)) return IDENTITY_REDACTED_TOKEN;
  const nextSeen = new Set(seen);
  nextSeen.add(value);
  if (Array.isArray(value)) {
    return value.map((item) => redactNested(item, nextSeen));
  }
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
    out[k] = redactNested(redactIdentityAttr(k, v), nextSeen);
  }
  return out;
}

function identitySnapshot(identity: Identity): Record<string, unknown> {
  const snap: Record<string, unknown> = {
    id: identity.id,
    type: identity.type,
  };
  if (Array.isArray(identity.roles) && identity.roles.length > 0) {
    snap.roles = [...identity.roles];
  }
  const parent = (identity as unknown as { onBehalfOf?: Identity | null }).onBehalfOf;
  if (parent && typeof parent === "object" && "id" in parent) {
    snap.on_behalf_of = identitySnapshot(parent);
  }
  const attrs = identity.attrs ?? {};
  if (attrs && typeof attrs === "object") {
    for (const [k, v] of Object.entries(attrs)) {
      if (IDENTITY_RESERVED_KEYS.has(k)) continue;
      snap[k] = redactNested(redactIdentityAttr(k, v), new Set());
    }
  }
  return snap;
}

export function extractIdentityDict(context?: Context | null): Record<string, unknown> | null {
  if (!context || !context.identity) return null;
  return identitySnapshot(context.identity);
}

export function auditPayloadExtras(context?: Context | null): Record<string, unknown> {
  const extras: Record<string, unknown> = {
    caller_id: extractCallerId(context),
  };
  const ident = extractIdentityDict(context);
  if (ident !== null) {
    extras.identity = ident;
  }
  return extras;
}
