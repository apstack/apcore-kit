export const bindingDisplayMap = new Map<string, Record<string, unknown>>();

/**
 * Internal accessor for the binding display overlay map — used by
 * `display-helpers.ts#getDisplay` as a fallback when the descriptor itself
 * carries no resolved display metadata.
 */
export function lookupBindingDisplay(moduleId: string): Record<string, unknown> | undefined {
  return bindingDisplayMap.get(moduleId);
}

/**
 * Clear the binding display overlay map. Primarily for tests.
 */
export function clearBindingDisplayMap(): void {
  bindingDisplayMap.clear();
}

