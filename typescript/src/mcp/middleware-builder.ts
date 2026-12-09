/**
 * Build apcore middleware instances from Config Bus `mcp.middleware` entries.
 *
 * Config Bus schema (YAML, snake_case — matches Python/Rust bridges):
 *
 * ```yaml
 * mcp:
 *   middleware:
 *     - type: retry
 *       max_retries: 3
 *       strategy: exponential
 *       base_delay_ms: 100
 *       max_delay_ms: 5000
 *       jitter: true
 *     - type: logging
 *       log_inputs: true
 *       log_outputs: true
 *       log_errors: true
 *     - type: error_history
 *       max_entries_per_module: 50
 *       max_total_entries: 1000
 * ```
 *
 * Config Bus keys are snake_case (cross-language convention). The builder
 * translates them to the camelCase fields the TypeScript apcore-js constructors
 * expect. Mirrors the Python `middleware_builder.build_middleware_from_config`
 * and Rust `middleware_builder::build_middleware_from_config` contracts.
 * Unknown `type` throws so misconfiguration fails loudly at startup.
 */

import { ErrorHistory, ErrorHistoryPerceptionMiddleware as ErrorHistoryMiddleware } from "apcore-js/perception";
import { ObsLoggingMiddleware } from "../ops/index.js";
import { RetryMiddleware } from "../runtime/index.js";

export interface MiddlewareConfigEntry {
  type: string;
  [key: string]: unknown;
}

/**
 * Convert snake_case → camelCase, preserving single-word keys unchanged.
 */
function snakeToCamel(key: string): string {
  return key.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

/**
 * Construct apcore middleware instances from Config Bus entries.
 *
 * Returns an empty array if `entries` is empty or apcore-js is not installed.
 * Throws on unknown `type` or malformed entry.
 */
export async function buildMiddlewareFromConfig(
  entries: MiddlewareConfigEntry[] | null | undefined,
): Promise<unknown[]> {
  if (!entries || entries.length === 0) {
    return [];
  }

  const instances: unknown[] = [];
  for (let idx = 0; idx < entries.length; idx += 1) {
    const entry = entries[idx];
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new Error(
        `mcp.middleware[${idx}] must be an object with a 'type' key`,
      );
    }
    const { type, ...kwargs } = entry;
    if (!type || typeof type !== "string") {
      throw new Error(`mcp.middleware[${idx}] missing required 'type' key`);
    }

    switch (type) {
      case "retry": {
        // Map snake_case Config Bus keys -> camelCase RetryConfig fields.
        const cfg: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(kwargs)) {
          cfg[snakeToCamel(k)] = v;
        }
        instances.push(
          Object.keys(cfg).length
            ? new RetryMiddleware(cfg)
            : new RetryMiddleware(),
        );
        break;
      }
      case "logging": {
        instances.push(new ObsLoggingMiddleware());
        break;
      }
      case "error_history": {
        const allowedKeys = new Set([
          "max_entries_per_module",
          "max_total_entries",
          "max_entries",
        ]);
        const extra = Object.keys(kwargs).filter((k) => !allowedKeys.has(k));
        if (extra.length) {
          throw new Error(
            `mcp.middleware[${idx}] (error_history) got unexpected keys: ${extra
              .sort()
              .join(", ")}`,
          );
        }
        const maxEntries =
          (kwargs["max_total_entries"] as number | undefined) ??
          (kwargs["max_entries_per_module"] as number | undefined) ??
          (kwargs["max_entries"] as number | undefined);
        const history = new ErrorHistory(maxEntries !== undefined ? { maxEntries } : {});
        instances.push(new ErrorHistoryMiddleware(history));
        break;
      }
      default:
        throw new Error(
          `mcp.middleware[${idx}] unknown type '${type}'. ` +
            "Known built-in types: retry, logging, error_history",
        );
    }
  }

  return instances;
}
