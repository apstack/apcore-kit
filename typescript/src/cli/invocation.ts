import { CancelToken, Context, Executor as CoreExecutor, type AuditRecoveryPayload } from "apcore-js";
import { buildCliContext } from "./access.js";
import type { Executor } from "./cli.js";

export interface CliInvocation {
  context: Context | undefined;
  diagnostic(): AuditRecoveryPayload | null;
  close(): void;
}

export function beginCliInvocation(executor: Executor, listenForInterrupt = true): CliInvocation {
  if (!(executor instanceof CoreExecutor) || !executor.isGoverned) {
    return { context: buildCliContext(), diagnostic: () => null, close() {} };
  }
  const token = new CancelToken();
  const context = buildCliContext(undefined, token) ?? Context.create(null, null, token);
  const capture = context.withAuditDiagnosticCapture();
  if (!listenForInterrupt) return { ...capture, close() {} };
  const interrupt = (): void => token.cancel();
  process.once("SIGINT", interrupt);
  return { ...capture, close: () => { process.off("SIGINT", interrupt); } };
}
