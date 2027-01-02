import { AsyncLocalStorage } from "node:async_hooks";
import type { CliIdentitySpec } from "./access.js";
import type { ErrorWriter } from "./error-output.js";

// Scope the library's process-oriented helpers to a single parse. Never patch
// process streams, process.exit, or the host's installed standalone handlers.
export interface EmbeddedScope {
  identity: CliIdentitySpec | null;
  stderr?: ErrorWriter;
  stdout?: ErrorWriter;
  stdin?: string;
  exit?: (code: number) => void;
  signal?: AbortSignal;
  timeoutMs?: number;
  diagnostic?: string;
}

export const embeddedScope = new AsyncLocalStorage<EmbeddedScope>();

export function writeError(text: string): unknown {
  const scope = embeddedScope.getStore();
  if (scope) scope.diagnostic = text.trim();
  return (scope?.stderr ?? process.stderr).write(text);
}

export function writeOutput(text: string): void {
  (embeddedScope.getStore()?.stdout ?? process.stdout).write(text);
}
