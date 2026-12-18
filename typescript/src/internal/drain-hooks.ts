import { InvalidInputError } from "apcore-js";

export function hasDrainHook(module: unknown): boolean {
  const hooks = module as { onDrain?: unknown; on_drain?: unknown } | null | undefined;
  return typeof hooks?.onDrain === "function" || typeof hooks?.on_drain === "function";
}

export function validateDrainHookPair(module: unknown): void {
  const hooks = module as { onDrainAborted?: unknown; on_drain_aborted?: unknown } | null | undefined;
  const hasRecovery = typeof hooks?.onDrainAborted === "function" || typeof hooks?.on_drain_aborted === "function";
  if (hasDrainHook(module) && !hasRecovery) {
    throw new InvalidInputError("Managed reload requires both drain and drain recovery hooks");
  }
}
