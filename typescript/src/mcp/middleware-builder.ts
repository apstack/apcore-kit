/**
 * Retired `mcp.middleware` config key guard (APCore Kit 0.3 §3.2).
 *
 * Legacy declarative `mcp.middleware` chains are retired in APCore 0.35 / Kit 0.3.
 * Non-empty entries fail closed with `CONFIG_INVALID` naming the retired key and
 * its typed 0.3 replacements.
 */

import { ModuleError } from "apcore-js";

export interface MiddlewareConfigEntry {
  type: string;
  [key: string]: unknown;
}

export async function buildMiddlewareFromConfig(
  entries: readonly MiddlewareConfigEntry[] | undefined,
): Promise<unknown[]> {
  if (!entries || entries.length === 0) {
    return [];
  }
  throw new ModuleError(
    "CONFIG_INVALID",
    "Retired configuration key 'mcp.middleware' is not supported in APCore Kit 0.3. " +
      "Use typed extensions instead: admissionGuards (CircuitBreakerGuard), " +
      "OuterRetryDriver, resourceFactories, and outcomeObservers " +
      "(LoggingObserver, MetricsObserver, ErrorHistoryObserver, UsageObserver).",
  );
}
