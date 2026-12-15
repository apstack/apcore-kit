/**
 * ElicitationApprovalHandler: bridges MCP elicitation to apcore's approval system.
 *
 * Uses the MCP elicit callback (injected into Context.data) to present
 * approval requests to the human user via the MCP client.
 */

import { createHash, randomBytes, randomUUID } from "node:crypto";
import {
  createApprovalResult,
  type ApprovalBinding,
  type ApprovalConsumeResult,
  type ApprovalVerification,
  type ApprovalHandler,
} from "apcore-js";
import type { ApprovalAuditCoordinator } from "apcore-js/core";
import { canIssueApprovalReply, hasGovernedApprovalInvocation, recordPendingApproval } from "../approval-reply.js";
import { supportsGovernedApprovalStore } from "../approval-store.js";
import { MCP_ELICIT_KEY } from "../helpers.js";
import type { ApprovalPrincipal, ApprovalScope, ApprovalStore } from "../approval-store.js";

export interface ApprovalRequest {
  moduleId: string;
  description?: string | null;
  arguments: Record<string, unknown>;
  callerId?: string | null;
  authorityKey?: string;
  binding?: ApprovalBinding;
  attemptId?: string;
  auditRequired?: boolean;
  context?: {
    data?: Record<string, unknown>;
    identity?: ApprovalIdentity | null;
    callerId?: string | null;
  } | null;
}

type ApprovalIdentity = Pick<ApprovalPrincipal, "type" | "id"> & { authorityKey?(): string | null };

export interface ApprovalResult {
  status: "approved" | "rejected" | "timeout" | "pending";
  /** Human-readable explanation. Never used to carry the approval id. */
  reason?: string | null;
  /** Confidential credential for the Core gate when status is pending. */
  approvalId?: string;
  /** Public record ID for telemetry and the operator. */
  auditId?: string;
}

/**
 * JSON Schema (MCP elicitation requestedSchema) for a yes/no approval prompt.
 * A boolean gives form-rendering clients (Cursor, Codex, ...) a concrete control
 * to display; an empty schema is tolerated by minimal SDK clients but
 * ignored/rejected by form-rendering clients, so the request returns no response
 * and the gate fails closed.
 */
const APPROVAL_SCHEMA: Record<string, unknown> = {
  type: "object",
  title: "Approval required",
  properties: {
    approve: {
      type: "boolean",
      title: "Approve this action?",
      description: "Select yes to allow the operation to proceed.",
    },
  },
  required: ["approve"],
};

export class ElicitationApprovalHandler implements ApprovalHandler {
  /**
   * Request approval via MCP elicitation.
   *
   * Extracts the elicit callback from request.context.data, builds
   * an approval message, and maps the elicit response to an ApprovalResult.
   */
  async requestApproval(request: ApprovalRequest): Promise<ReturnType<typeof createApprovalResult>> {
    return createApprovalResult(await this.elicit(request));
  }

  private async elicit(request: ApprovalRequest): Promise<ApprovalResult> {
    const data = request.context?.data ?? null;
    if (data === null) {
      return { status: "rejected", reason: "No context available for elicitation" };
    }

    const elicitCallback = data[MCP_ELICIT_KEY] as
      | ((
          message: string,
          requestedSchema?: Record<string, unknown>,
        ) => Promise<{ action: string; content?: Record<string, unknown> } | null>)
      | undefined;

    if (!elicitCallback) {
      return { status: "rejected", reason: "No elicitation callback available" };
    }

    const message =
      `Approval required for tool: ${request.moduleId}\n\n` +
      `${request.description ?? ""}\n\n` +
      `Arguments: ${JSON.stringify(request.arguments)}`;

    let result: { action: string; content?: Record<string, unknown> } | null;
    try {
      // Send a non-empty schema so form-rendering clients can display an
      // approve/deny control; an empty schema is silently dropped by them.
      result = await elicitCallback(message, APPROVAL_SCHEMA);
    } catch {
      return { status: "rejected", reason: "Elicitation request failed" };
    }

    if (result === null || result === undefined) {
      return { status: "rejected", reason: "Elicitation returned no response" };
    }

    if (result.action !== "accept") {
      return { status: "rejected", reason: `User action: ${result.action}` };
    }

    // action === "accept": honor an explicit approve=false from the form;
    // clients that render no field send none, so accept itself means approval.
    // Only a literal boolean `true` counts as approval: truthy containers such
    // as `[]` or `{}` must fail closed rather than approving by coercion.
    const content = result.content;
    if (content && Object.hasOwn(content, "approve") && content.approve !== undefined) {
      if (content.approve !== true) {
        return { status: "rejected", reason: "User declined approval" };
      }
    }
    return { status: "approved" };
  }

  async verifyApproval(): Promise<ApprovalVerification> {
    return { valid: false, status: "rejected", reason: "Elicitation does not issue resume credentials" };
  }

  async consumeApproval(): Promise<ApprovalConsumeResult> {
    return { consumed: false, status: "rejected", reason: "Elicitation does not issue resume credentials" };
  }
}

const PUBLIC_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

export function isPublicApprovalId(value: unknown): value is string {
  return typeof value === "string" && PUBLIC_ID.test(value);
}

function approvalRecordId(credential: string): string | null {
  if (credential.length !== 101) return null;
  const [id, secret, remainder] = credential.split(".");
  return remainder === undefined && isPublicApprovalId(id) && /^[0-9a-f]{64}$/.test(secret ?? "") ? id : null;
}

export function isApprovalResumeToken(value: unknown): value is string {
  return typeof value === "string" && approvalRecordId(value) !== null;
}

function sha256(value: string): string {
  return createHash("sha256").update(value).digest("hex");
}

export function approvalPrincipal(identity: ApprovalIdentity | null | undefined): ApprovalPrincipal | null {
  if (!identity) return null;
  const authority = identity.authorityKey?.() ?? null;
  return {
    type: identity.type,
    id: identity.id,
    ...(authority === null ? {} : { authorityKey: sha256("apcore-approval-authority-v1\0" + authority) }),
  };
}

function businessArguments(request: ApprovalRequest): Record<string, unknown> {
  const { _approval_token: _, ...args } = request.arguments;
  return args;
}

function invocationScope(request: ApprovalRequest): ApprovalScope {
  const identity = request.context?.identity;
  const binding = request.binding;
  const callerId = request.callerId ?? request.context?.callerId ?? null;
  const { moduleVersion, canonicalArgsDigest } = request as { moduleVersion?: unknown; canonicalArgsDigest?: unknown };
  if (!binding || binding.resolvedModuleId !== request.moduleId || binding.callerId !== callerId ||
      (binding.identityProjection ?? undefined) !== request.authorityKey ||
      binding.moduleVersion !== moduleVersion || binding.canonicalArgsDigest !== canonicalArgsDigest) {
    throw new Error("Invalid governed approval binding");
  }
  return {
    principal: approvalPrincipal(identity),
    callerId,
    moduleId: request.moduleId,
    argumentsDigest: binding.canonicalArgsDigest,
    binding,
  };
}

function rejected(reason: string): ApprovalResult {
  return { status: "rejected", reason };
}

/**
 * Phase B handler with separate public record IDs and resume credentials.
 * The operator callback receives only the public ID and business arguments.
 */
export class StorageBackedApprovalHandler {
  private readonly store: ApprovalStore;
  private readonly notifyCallback?: (approvalId: string, moduleId: string, args: Record<string, unknown>) => Promise<void>;

  constructor(
    store: ApprovalStore,
    options: {
      notifyCallback?: (approvalId: string, moduleId: string, args: Record<string, unknown>) => Promise<void>;
    } = {},
  ) {
    this.store = store;
    this.notifyCallback = options.notifyCallback;
  }

  assertScopedSupport(): void {
    if (!this.supportsGovernedScope) throw new Error("Phase B requires a governed approval store");
  }

  get supportsAuthorityScope(): boolean {
    return this.supportsGovernedScope && this.store.supportsAuthorityScope === true;
  }

  get supportsGovernedScope(): boolean {
    return supportsGovernedApprovalStore(this.store);
  }

  /** Bind the provider to the server's private foreground response path. */
  forMcpServer(): Pick<StorageBackedApprovalHandler,
    "checkApprovalForPrincipal" | "supportsAuthorityScope"> & ApprovalHandler & ApprovalAuditCoordinator {
    const isForeground = (request: ApprovalRequest) => canIssueApprovalReply(
      request.moduleId, request.callerId ?? request.context?.callerId ?? null, request.context?.data,
    );
    return {
      supportsAuthorityScope: this.supportsAuthorityScope,
      requestApproval: async request => createApprovalResult(isForeground(request) &&
        hasGovernedApprovalInvocation(request.moduleId, request.callerId ?? null, this)
        ? await this.requestApproval(request)
        : rejected("Scoped approval requires a direct tool call")),
      checkApprovalForPrincipal: this.checkApprovalForPrincipal.bind(this),
      verifyApproval: (credential, binding) => this.verifyApproval(credential, binding),
      consumeApproval: (credential, binding) => this.consumeApproval(credential, binding),
      confirmApprovalAudit: async (correlationId, attemptId, auditId, receipt) =>
        await this.store.confirmApprovalAudit?.(correlationId, attemptId, auditId, receipt)
          ?? { confirmed: false, gateState: "failed" },
    };
  }

  private async requestApproval(request: ApprovalRequest): Promise<ApprovalResult> {
    if (!supportsGovernedApprovalStore(this.store)) {
      return rejected("Scoped approval unavailable");
    }
    if (request.authorityKey !== undefined && !this.supportsAuthorityScope) {
      return rejected("Approval authority binding unavailable");
    }
    const args = businessArguments(request);
    const contextData = request.context?.data;
    let scope: ApprovalScope;
    let auditId: string;
    let credential: string;
    try {
      scope = invocationScope(request);
      auditId = randomUUID();
      credential = `${auditId}.${randomBytes(32).toString("hex")}`;
      if (request.auditRequired && (!request.attemptId || !this.store.confirmApprovalAudit)) {
        return rejected("Approval store lacks required audit gating");
      }
      await this.store.saveScopedPending(auditId, sha256(credential), scope,
        request.auditRequired ? request.attemptId : undefined);
    } catch {
      console.warn("[apcore-mcp] Approval could not be recorded");
      return rejected("Approval could not be recorded");
    }

    if (this.notifyCallback) {
      try {
        await this.notifyCallback(auditId, scope.moduleId, args);
      } catch {
        console.warn("[apcore-mcp] Approval notification failed");
      }
    }
    recordPendingApproval(scope.moduleId, scope.callerId, contextData, { approvalId: auditId, resumeToken: credential });
    return { status: "pending", approvalId: credential, auditId };
  }

  async checkApprovalForPrincipal(
    approvalId: string, principal: ApprovalPrincipal | null,
  ): Promise<ApprovalResult> {
    if (!isPublicApprovalId(approvalId) || !supportsGovernedApprovalStore(this.store)) {
      return rejected("Approval record not found");
    }
    if (principal?.authorityKey !== undefined && !this.supportsAuthorityScope) return rejected("Approval record not found");
    try {
      const record = await this.store.getScopedResult(approvalId, principal);
      return record ? { status: record.status, auditId: approvalId } : rejected("Approval record not found");
    } catch {
      return rejected("Approval status unavailable");
    }
  }

  private async matchGoverned(credential: string, binding: ApprovalBinding, consume: boolean): Promise<string | null> {
    const publicId = approvalRecordId(credential);
    if (publicId === null || !supportsGovernedApprovalStore(this.store) ||
        !hasGovernedApprovalInvocation(binding.resolvedModuleId, binding.callerId, this)) return null;
    try {
      const verifier = sha256(credential);
      const matched = consume
        ? await this.store.consumeGoverned(publicId, verifier, binding)
        : await this.store.verifyGoverned(publicId, verifier, binding);
      return matched ? publicId : null;
    } catch {
      return null;
    }
  }

  private async verifyApproval(credential: string, binding: ApprovalBinding): Promise<ApprovalVerification> {
    const publicId = await this.matchGoverned(credential, binding, false);
    return publicId === null ? { valid: false, status: "rejected" }
      : { valid: true, status: "approved", approvalCorrelationId: publicId };
  }

  private async consumeApproval(credential: string, binding: ApprovalBinding): Promise<ApprovalConsumeResult> {
    const publicId = await this.matchGoverned(credential, binding, true);
    return publicId === null ? { consumed: false, status: "rejected" }
      : { consumed: true, status: "consumed", approvalCorrelationId: publicId };
  }
}
