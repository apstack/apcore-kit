/**
 * Observability wiring for apcore-mcp.
 *
 * Bundles Kit ops' `MetricsCollector` + `MetricsObserver` and Kit ops'
 * `UsageCollector` + `UsageObserver` so the bridge can auto-install them as
 * Step 11 OutcomeObservers when the caller passes `observability: true` (or
 * `metricsCollector: true`) to `serve()`, `asyncServe()`, or the
 * `APCoreMCP` constructor.
 *
 * Back-compat: when `metricsCollector` is already a concrete
 * `MetricsExporter` instance, it is passed through unchanged (existing
 * behaviour). When it is `true`, a fresh MetricsCollector is created and the
 * matching `MetricsObserver` installed via `executor.addOutcomeObserver()`.
 */

import {
  MetricsCollector,
  MetricsObserver,
  UsageCollector,
  UsageObserver,
} from "../../ops/index.js";
import type { OutcomeObserver } from "apcore-js";
import type { MetricsExporter } from "./transport.js";

/** Collector and observer shapes returned from ops. */
export interface ObservabilityStack {
  /** Prometheus exporter (also doubles as the /metrics source). */
  metricsCollector: MetricsExporter | undefined;
  /** Kit ops UsageCollector with `getSummary(period)` and `getModule(moduleId, period)`. */
  usageCollector: UsageCollector | undefined;
  /** OutcomeObserver instances already installed on the executor. */
  middleware: OutcomeObserver[];
  detach(): void;
}

/**
 * Flag-style options for observability auto-wiring. When `true` or an empty
 * config is passed, both metrics and usage observers are installed.
 */
export type ObservabilityFlag =
  | boolean
  | {
      metrics?: boolean;
      usage?: boolean;
      buckets?: number[];
      retentionHours?: number;
    };

/**
 * Build the observability stack and install OutcomeObservers on the executor.
 *
 * @param executor - apcore Executor instance (must expose
 *   `.addOutcomeObserver()` to install observers). When it is missing,
 *   observer installation is skipped with a warning and any instantiated
 *   collectors are still returned.
 * @param metricsCollector - Caller-supplied value. `true` → auto-instantiate.
 *   An existing `MetricsExporter` → pass through untouched. `undefined` /
 *   `false` → skip metrics.
 * @param observability - Master flag that additionally enables the usage
 *   observer. When `true`, both metrics and usage are installed unless
 *   already supplied. Fine-grained sub-toggles supported via the object form.
 */
export async function installObservability(
  executor: unknown,
  metricsCollector: MetricsExporter | boolean | undefined,
  observability: ObservabilityFlag | undefined,
): Promise<ObservabilityStack> {
  const target = executor as {
    addOutcomeObserver?(observer: OutcomeObserver): void;
    removeOutcomeObserver?(observer: OutcomeObserver): void;
  } | null | undefined;
  const stack: ObservabilityStack = {
    metricsCollector: undefined,
    usageCollector: undefined,
    middleware: [],
    detach: () => {
      for (const observer of stack.middleware.splice(0).reverse()) {
        target?.removeOutcomeObserver?.(observer);
      }
    },
  };

  const obsObj = typeof observability === "object" && observability !== null ? observability : null;
  const obsOn = observability === true || obsObj !== null;

  const wantMetrics =
    metricsCollector === true || (obsOn && (obsObj?.metrics ?? true));
  const wantUsage = obsOn && (obsObj?.usage ?? true);
  const hasPreMetrics =
    metricsCollector !== undefined &&
    metricsCollector !== null &&
    metricsCollector !== true &&
    metricsCollector !== false;

  // Back-compat: pre-instantiated MetricsExporter passed through.
  if (hasPreMetrics) {
    stack.metricsCollector = metricsCollector as MetricsExporter;
  }

  if (!wantMetrics && !wantUsage) {
    return stack;
  }

  const addObserverFn = target?.addOutcomeObserver?.bind(target);

  if (!addObserverFn) {
    console.warn(
      "installObservability: executor lacks addOutcomeObserver(); skipping observer installation",
    );
  }

  if (wantMetrics && !hasPreMetrics) {
    const collector = new MetricsCollector(obsObj?.buckets);
    stack.metricsCollector = collector;
    if (addObserverFn) {
      const obs = new MetricsObserver(collector);
      stack.middleware.push(obs);
    }
  }

  if (wantUsage) {
    const collector = new UsageCollector(
      obsObj?.retentionHours !== undefined ? { retentionHours: obsObj.retentionHours } : {},
    );
    stack.usageCollector = collector;
    if (addObserverFn) {
      const obs = new UsageObserver(collector);
      stack.middleware.push(obs);
    }
  }

  try {
    for (const observer of stack.middleware) addObserverFn?.(observer);
    return stack;
  } catch (error) {
    stack.detach();
    throw error;
  }
}
