import { AsyncLocalStorage } from "node:async_hooks";
import { auditJsonRpcError, type JsonRpcError } from "../adapters/errors.js";

export interface RpcAuditScope {
  failure?: { originalMessage: string; error: JsonRpcError };
}

const scopes = new AsyncLocalStorage<RpcAuditScope>();

export function withRpcAudit(scope: RpcAuditScope, run: () => void): void {
  scopes.run(scope, run);
}

export function noteRpcAuditError(error: unknown): void {
  const scope = scopes.getStore();
  if (scope && error instanceof Error) {
    const mapped = auditJsonRpcError(error);
    if (mapped) scope.failure = { originalMessage: error.message, error: mapped };
  }
}

export function rewriteAuditError(scope: RpcAuditScope, body: unknown): Record<string, unknown> | undefined {
  if (!scope.failure || body === null || typeof body !== "object") return undefined;
  const response = body as { error?: { code?: unknown; message?: unknown } };
  const { originalMessage, error } = scope.failure;
  if (response.error?.code !== error.code || response.error.message !== originalMessage) return undefined;
  return { ...response, error };
}
