/**
 * Pure in-memory MetricsCollector, MetricsMiddleware, and Prometheus text renderer.
 *
 * Zero `toolkit` imports (hosts or `app` compose `renderPrometheusMetrics` into
 * `toolkit`'s callback-based HTTP listener) and zero external storage dependencies.
 */

import { METRICS_STARTS, Middleware, ModuleError, type Context } from "apcore-js";

const DEFAULT_BUCKETS: readonly number[] = Object.freeze([
  0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
]);

export function escapeLabel(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\n/g, "\\n");
}

export class MetricsCollector {
  private readonly _buckets: readonly number[];
  private readonly _calls = new Map<string, number>();
  private readonly _errors = new Map<string, number>();
  private readonly _durCount = new Map<string, number>();
  private readonly _durSum = new Map<string, number>();
  private readonly _durBuckets = new Map<string, number[]>();

  constructor(buckets: readonly number[] = DEFAULT_BUCKETS) {
    this._buckets = Object.freeze([...buckets].sort((a, b) => a - b));
  }

  recordCall(
    moduleId: string,
    options: { status?: string; durationSeconds?: number; errorCode?: string } = {},
  ): void {
    const status = options.status ?? "success";
    const key = `${moduleId}\u0000${status}`;
    this._calls.set(key, (this._calls.get(key) ?? 0) + 1);
    if (options.errorCode !== undefined) {
      this.recordError(moduleId, options.errorCode);
    }
    if (options.durationSeconds !== undefined && options.durationSeconds >= 0) {
      this.observeDuration(moduleId, options.durationSeconds);
    }
  }

  recordError(moduleId: string, errorCode: string): void {
    const key = `${moduleId}\u0000${errorCode}`;
    this._errors.set(key, (this._errors.get(key) ?? 0) + 1);
  }

  observeDuration(moduleId: string, durationSeconds: number): void {
    if (durationSeconds < 0) return;
    this._durCount.set(moduleId, (this._durCount.get(moduleId) ?? 0) + 1);
    this._durSum.set(moduleId, (this._durSum.get(moduleId) ?? 0) + durationSeconds);
    let bcounts = this._durBuckets.get(moduleId);
    if (!bcounts) {
      bcounts = new Array<number>(this._buckets.length).fill(0);
      this._durBuckets.set(moduleId, bcounts);
    }
    for (let i = 0; i < this._buckets.length; i++) {
      if (durationSeconds <= this._buckets[i]!) {
        bcounts[i] = (bcounts[i] ?? 0) + 1;
      }
    }
  }

  getCallCounts(moduleId: string): { total: number; errors: number } {
    let total = 0;
    let errors = 0;
    for (const [key, count] of this._calls.entries()) {
      if (key.startsWith(`${moduleId}\u0000`)) total += count;
    }
    for (const [key, count] of this._errors.entries()) {
      if (key.startsWith(`${moduleId}\u0000`)) errors += count;
    }
    return { total, errors };
  }

  getAvgLatencyMs(moduleId: string): number {
    const count = this._durCount.get(moduleId) ?? 0;
    if (count === 0) return 0;
    return ((this._durSum.get(moduleId) ?? 0) / count) * 1000;
  }

  /** Estimate p99 from the cumulative histogram buckets. */
  estimateP99LatencyMs(moduleId: string): number {
    const count = this._durCount.get(moduleId) ?? 0;
    const counts = this._durBuckets.get(moduleId);
    if (count === 0 || counts === undefined) return 0;
    const target = count * 0.99;
    let lastBound = 0;
    for (const [index, bound] of this._buckets.entries()) {
      if (!Number.isFinite(bound)) continue;
      lastBound = bound;
      if (counts[index]! >= target) break;
    }
    return lastBound * 1000;
  }

  exportPrometheus(): string {
    const lines: string[] = [];

    lines.push("# HELP apcore_module_calls_total Total number of module calls.");
    lines.push("# TYPE apcore_module_calls_total counter");
    for (const [key, count] of [...this._calls.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
      const [mid, status] = key.split("\u0000");
      lines.push(
        `apcore_module_calls_total{module_id="${escapeLabel(mid!)}",status="${escapeLabel(status!)}"} ${count}`,
      );
    }

    lines.push("# HELP apcore_module_errors_total Total number of module errors.");
    lines.push("# TYPE apcore_module_errors_total counter");
    for (const [key, count] of [...this._errors.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
      const [mid, code] = key.split("\u0000");
      lines.push(
        `apcore_module_errors_total{module_id="${escapeLabel(mid!)}",error_code="${escapeLabel(code!)}"} ${count}`,
      );
    }

    lines.push("# HELP apcore_module_duration_seconds Module execution duration in seconds.");
    lines.push("# TYPE apcore_module_duration_seconds histogram");
    for (const mid of [...this._durCount.keys()].sort()) {
      const esc = escapeLabel(mid);
      const bcounts = this._durBuckets.get(mid) ?? new Array<number>(this._buckets.length).fill(0);
      for (let i = 0; i < this._buckets.length; i++) {
        lines.push(`apcore_module_duration_seconds_bucket{module_id="${esc}",le="${this._buckets[i]}"} ${bcounts[i]}`);
      }
      lines.push(`apcore_module_duration_seconds_bucket{module_id="${esc}",le="+Inf"} ${this._durCount.get(mid) ?? 0}`);
      lines.push(`apcore_module_duration_seconds_sum{module_id="${esc}"} ${(this._durSum.get(mid) ?? 0).toFixed(6)}`);
      lines.push(`apcore_module_duration_seconds_count{module_id="${esc}"} ${this._durCount.get(mid) ?? 0}`);
    }

    return `${lines.join("\n")}\n`;
  }
}

export class MetricsMiddleware extends Middleware {
  private readonly _collector: MetricsCollector;

  constructor(collector: MetricsCollector, priority = 800) {
    super(priority);
    this._collector = collector;
  }

  override before(_moduleId: string, _inputs: Record<string, unknown>, context: Context): null {
    const starts = (METRICS_STARTS.get(context) as number[] | undefined) ?? [];
    starts.push(performance.now());
    METRICS_STARTS.set(context, starts);
    return null;
  }

  private _popDurationSeconds(context: Context): number {
    if (context.executionDurationMs !== undefined) return context.executionDurationMs / 1000;
    const starts = METRICS_STARTS.get(context) as number[] | undefined;
    const start = starts?.pop();
    return start !== undefined ? Math.max(0, (performance.now() - start) / 1000) : 0;
  }

  override after(
    moduleId: string,
    _inputs: Record<string, unknown>,
    _output: Record<string, unknown>,
    context: Context,
  ): null {
    const durationSeconds = this._popDurationSeconds(context);
    this._collector.recordCall(moduleId, { status: "success", durationSeconds });
    return null;
  }

  override onError(
    moduleId: string,
    _inputs: Record<string, unknown>,
    error: Error,
    context: Context,
  ): null {
    const durationSeconds = this._popDurationSeconds(context);
    const errorCode = error instanceof ModuleError ? error.code : error.name;
    this._collector.recordCall(moduleId, { status: "error", durationSeconds, errorCode });
    return null;
  }
}

export interface UsagePrometheusSource {
  exportPrometheus?(): string;
}

export function renderPrometheusMetrics(
  collector: Pick<MetricsCollector, "exportPrometheus">,
  usageCollector?: UsagePrometheusSource | null,
): string {
  let out = collector.exportPrometheus();
  if (usageCollector && typeof usageCollector.exportPrometheus === "function") {
    out += usageCollector.exportPrometheus();
  }
  return out;
}
