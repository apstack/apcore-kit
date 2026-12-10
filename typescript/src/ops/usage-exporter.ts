/**
 * Push-style `UsageExporter` consuming Core `apcore-js` `UsageCollector`.
 */

import type { UsageCollector } from "./usage.js";

export interface UsageExporter {
  export(summary: Record<string, unknown>): void | Promise<void>;
  shutdown(): void | Promise<void>;
}

export class NoopUsageExporter implements UsageExporter {
  export(_summary: Record<string, unknown>): void {
    // Drops every summary.
  }

  shutdown(): void {
    // No-op.
  }
}

export interface PeriodicUsageExporterOptions {
  intervalSeconds?: number;
}

export class PeriodicUsageExporter {
  private readonly _collector: UsageCollector;
  private readonly _exporter: UsageExporter;
  private readonly _intervalMs: number;
  private _timer: ReturnType<typeof setInterval> | null = null;
  private _inFlight: Promise<void> | null = null;
  private _stopPromise: Promise<void> | null = null;
  private _started = false;

  constructor(
    collector: UsageCollector,
    exporter: UsageExporter,
    options: PeriodicUsageExporterOptions = {},
  ) {
    const intervalSeconds = options.intervalSeconds ?? 3600;
    if (intervalSeconds <= 0) {
      throw new RangeError("intervalSeconds must be > 0");
    }
    this._collector = collector;
    this._exporter = exporter;
    this._intervalMs = Math.max(1, Math.floor(intervalSeconds * 1000));
  }

  start(): void {
    if (this._timer !== null) return;
    this._stopPromise = null;
    this._started = true;
    this._timer = setInterval(() => {
      if (this._inFlight !== null) return;
      const run = this._tick().finally(() => {
        if (this._inFlight === run) {
          this._inFlight = null;
        }
      });
      this._inFlight = run;
    }, this._intervalMs);
    const timerObj = this._timer as unknown as { unref?: () => void };
    if (typeof timerObj.unref === "function") {
      timerObj.unref();
    }
  }

  async stop(): Promise<void> {
    if (this._stopPromise !== null) {
      return this._stopPromise;
    }
    if (!this._started) return;
    this._started = false;
    this._stopPromise = (async () => {
      if (this._timer !== null) {
        clearInterval(this._timer);
        this._timer = null;
      }
      if (this._inFlight) {
        try {
          await this._inFlight;
        } catch {
          // Isolate export errors on drain.
        }
        this._inFlight = null;
      }
      try {
        await this._exporter.shutdown();
      } catch {
        // Isolate exporter shutdown errors.
      }
    })();
    return this._stopPromise;
  }

  private async _tick(): Promise<void> {
    try {
      const collector = this._collector as unknown as {
        getSummary?: () => unknown;
        getAllStats?: () => unknown;
      };
      const summaries =
        typeof collector.getSummary === "function"
          ? collector.getSummary()
          : collector.getAllStats?.();
      await this._exporter.export({ modules: summaries });
    } catch {
      // Never crash the periodic loop on export errors.
    }
  }
}
