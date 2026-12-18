import type { Request } from "express";
import { createHash } from "node:crypto";
import { ServerCallContext, UnauthenticatedUser } from "@a2a-js/sdk/server";
import type { User } from "@a2a-js/sdk/server";
import type { Identity } from "apcore-js";
import { verifiedPartition } from "../../internal/verified-partition.js";
import { getAuthIdentity } from "../auth/storage.js";

export const TASK_OWNER_KEY = "apcoreOwner";
export const TASK_SKILL_KEY = "apcoreSkill";
const OWNER_PREFIX = "apcore:";

export function scopedOwner(identity: Identity | null): string | null {
  if (identity === null) return null;
  const partition = verifiedPartition(identity);
  const owner = identity.ownerKey?.() ?? null;
  const partitionedOwner = partition === null ? owner : JSON.stringify([partition, owner ?? identity.id]);
  return partitionedOwner === null
    ? null
    : createHash("sha256").update("apcore-a2a-owner-v1\0" + partitionedOwner).digest("hex");
}

/**
 * Adapts an apcore `Identity` to a2a-js's `User` interface.
 *
 * `userName` identifies the owner's bucket in a2a-js. The scoped namespace
 * binds the actor and effective subject while staying stable on scope refresh.
 */
export class IdentityUser implements User {
  constructor(readonly identity: Identity) {}

  get isAuthenticated(): boolean {
    return true;
  }

  get userName(): string {
    const owner = scopedOwner(this.identity);
    if (owner !== null) return `${OWNER_PREFIX}scoped:${owner}`;
    const legacy = this.identity.id;
    return legacy.startsWith(OWNER_PREFIX) ? `${OWNER_PREFIX}legacy:${legacy}` : legacy;
  }
}

/**
 * `UserBuilder` that carries the authenticated principal into the
 * `ServerCallContext`.
 *
 * a2a-js scopes every task-addressed operation by an *owner* resolved from that
 * context: `InMemoryTaskStore` and `InMemoryPushNotificationStore` both bucket
 * by `ownerResolver(context)`, whose default `resolveUserScope` returns
 * `context.user?.userName`, and `DefaultRequestHandler` loads the task from
 * that context-scoped store before `getTask`, `cancelTask`, `listTasks` and all
 * four push-notification-config methods.
 *
 * That machinery was inert here because the handlers were mounted with
 * `UserBuilder.noAuthentication`: every request built a context with
 * `UnauthenticatedUser`, so every caller shared one owner bucket. `ListTasks`
 * returned every caller's tasks including their full stdout, any principal
 * could read or cancel another's task by id, and any principal could point
 * another's terminal `statusUpdate` at a webhook of its choosing or delete the
 * owner's push config. Only the unguessability of a UUIDv4 task id stood in the
 * way.
 *
 * Callers with no `Identity` fall back to `UnauthenticatedUser` -- a single
 * shared owner bucket. That covers both "no authenticator configured" and "an
 * authenticator configured with `requireAuth: false` that did not authenticate
 * this request". Single-tenant deployments are therefore unaffected; a
 * permissive-mode deployment gets scoping only between authenticated callers.
 *
 * The identity is read from the `AsyncLocalStorage` that `createAuthMiddleware`
 * enters before `next()`, so it is in scope for every downstream handler. The
 * `req` argument is unused for that reason.
 */
export function identityUserBuilder(_req: Request): Promise<User> {
  const identity = getAuthIdentity();
  return Promise.resolve(identity ? new IdentityUser(identity) : new UnauthenticatedUser());
}

/**
 * A `ServerCallContext` for the shared unauthenticated owner bucket.
 *
 * Used by in-process call sites that have no HTTP request to build from (the
 * `/health` store probe). Explicit so those sites cannot accidentally read an
 * authenticated principal's tasks.
 */
export function anonymousContext(): ServerCallContext {
  return new ServerCallContext({ user: new UnauthenticatedUser() });
}

/**
 * The apcore `Identity` behind a `ServerCallContext`, if authenticated.
 *
 * The extended Agent Card filters skills against the caller's own identity
 * (srs FR-AGC-004), and an ACL rule's `conditions` block reads `identityType`
 * and `roles` — none of which survive the reduction to `userName`.
 *
 * Returns `null` for `UnauthenticatedUser`, which is the value the card filter
 * treats as the anonymous principal.
 */
export function identityOf(context: ServerCallContext | undefined): Identity | null {
  const user = context?.user as { identity?: Identity } | undefined;
  return user?.identity ?? null;
}
