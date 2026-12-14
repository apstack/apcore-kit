/**
 * Tests for LoggingObserver (Kit 0.3 replacement for retired runtime LoggingMiddleware).
 */

import { describe, expect, it } from "vitest";
import * as kitRuntime from "apcore-kit/runtime";
import { ContextLogger, LoggingObserver } from "apcore-kit/ops";

function makeHarness(opts: { logInputs?: boolean; logOutputs?: boolean } = {}) {
  const lines: string[] = [];
  const logger = new ContextLogger({ name: "test", output: { write: (s) => lines.push(s) } });
  const observer = new LoggingObserver({ logger, ...opts });
  return { observer, lines };
}

describe("LoggingObserver (replaces retired LoggingMiddleware)", () => {
  it("removes LoggingMiddleware from apcore-kit/runtime exports", () => {
    expect(kitRuntime).not.toHaveProperty("LoggingMiddleware");
  });

  it("logs completed calls at info level with module_id, duration_ms, inputs, and output", () => {
    const { observer, lines } = makeHarness();
    observer.observe({
      attemptId: "att-1",
      traceId: "trace-1",
      moduleId: "demo.add",
      moduleOutcome: "ok",
      errorCode: null,
      durationMs: 4,
      redactedInputs: { a: 1 },
      redactedOutput: { sum: 2 },
    });
    expect(lines).toHaveLength(1);
    const parsed = JSON.parse(lines[0]!);
    expect(parsed.level).toBe("info");
    expect(parsed.message).toBe("Module call completed");
    expect(parsed.extra).toMatchObject({
      module_id: "demo.add",
      duration_ms: 4,
      trace_id: "trace-1",
      attempt_id: "att-1",
      inputs: { a: 1 },
      output: { sum: 2 },
    });
  });

  it("logs failed calls at error level with error_code and error_message", () => {
    const { observer, lines } = makeHarness();
    observer.observe({
      attemptId: "att-2",
      traceId: "trace-2",
      moduleId: "demo.fail",
      moduleOutcome: "error",
      errorCode: "MODULE_EXECUTE_ERROR",
      errorMessage: "kaboom",
      durationMs: 7,
      redactedInputs: { a: 1 },
      redactedOutput: null,
    });
    expect(lines).toHaveLength(1);
    const parsed = JSON.parse(lines[0]!);
    expect(parsed.level).toBe("error");
    expect(parsed.message).toBe("Module call failed");
    expect(parsed.extra).toMatchObject({
      module_id: "demo.fail",
      error_code: "MODULE_EXECUTE_ERROR",
      error_message: "kaboom",
    });
  });

  it("honours logInputs=false and logOutputs=false", () => {
    const { observer, lines } = makeHarness({ logInputs: false, logOutputs: false });
    observer.observe({
      moduleId: "demo.quiet",
      moduleOutcome: "ok",
      errorCode: null,
      durationMs: 1,
      redactedInputs: { a: 1 },
      redactedOutput: { b: 2 },
    });
    const parsed = JSON.parse(lines[0]!);
    expect(parsed.extra.inputs).toBeUndefined();
    expect(parsed.extra.output).toBeUndefined();
  });

  it("ignores malformed or empty outcome snapshots", () => {
    const { observer, lines } = makeHarness();
    observer.observe(null);
    observer.observe({});
    expect(lines).toHaveLength(0);
  });
});
