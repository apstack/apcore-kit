import { auditRecoveryToDetails, type AuditRecoveryPayload } from "apcore-js";

export interface InvocationAuditMetadata {
  recovery?: Record<string, unknown>;
  audit_diagnostic?: Record<string, unknown>;
}

export function invocationAuditMetadata(
  diagnostic: AuditRecoveryPayload | null | undefined,
  errorCode?: string,
): InvocationAuditMetadata | undefined {
  if (!diagnostic) return undefined;
  if (errorCode !== undefined) {
    return Object.freeze({ recovery: Object.freeze({ ...auditRecoveryToDetails(diagnostic), error_code: errorCode }) });
  }
  if (diagnostic.auditStatus === "dropped_fail_open") {
    return Object.freeze({ audit_diagnostic: Object.freeze(auditRecoveryToDetails(diagnostic)) });
  }
  return undefined;
}
