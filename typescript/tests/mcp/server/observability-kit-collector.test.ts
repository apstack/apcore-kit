import { describe, expect, it } from "vitest";
import { installObservability } from "../../../src/mcp/server/observability.js";
import { TransportManager } from "../../../src/mcp/server/transport.js";

function callBuiltinRoute(tm: TransportManager, url: string): Promise<{ status: number; body: string }> {
  const req = { method: "GET", url } as unknown as import("node:http").IncomingMessage;
  let status = 0;
  let body = "";
  const res = {
    writeHead(code: number) {
      status = code;
      return this;
    },
    end(chunk?: string) {
      if (chunk) body += chunk;
    },
  } as unknown as import("node:http").ServerResponse;
  const handled = (tm as unknown as {
    _handleBuiltinRoute(req: unknown, res: unknown, url: URL): boolean;
  })._handleBuiltinRoute(req, res, new URL(`http://x${url}`));
  expect(handled).toBe(true);
  return Promise.resolve({ status, body });
}

describe("MCP observability uses the Kit UsageCollector", () => {
  it("exposes getSummary/getModule and serves /usage JSON without a 500", async () => {
    const observers: Array<{ observe(outcome: unknown): void; constructor: { name: string } }> = [];
    const executor = {
      addOutcomeObserver(observer: { observe(outcome: unknown): void }) {
        observers.push(observer as never);
      },
    };
    const stack = await installObservability(executor, undefined, true);
    expect(stack.usageCollector).toBeDefined();
    expect(typeof stack.usageCollector?.getSummary).toBe("function");
    expect(typeof stack.usageCollector?.getModule).toBe("function");

    const usageObserver = observers.find((obs) => obs.constructor.name === "UsageObserver");
    expect(usageObserver).toBeDefined();
    usageObserver!.observe({
      moduleId: "demo.echo",
      callerId: "tester",
      durationMs: 4,
      moduleOutcome: "ok",
      errorCode: null,
    });

    const tm = new TransportManager();
    tm.setUsageCollector(stack.usageCollector!);
    const summary = await callBuiltinRoute(tm, "/usage?period=24h");
    expect(summary.status).toBe(200);
    const parsed = JSON.parse(summary.body) as { summary: Array<{ moduleId: string }>; period: string };
    expect(parsed.period).toBe("24h");
    expect(parsed.summary.map((row) => row.moduleId)).toContain("demo.echo");

    const module = await callBuiltinRoute(tm, "/usage?module_id=demo.echo&period=24h");
    expect(module.status).toBe(200);
    expect(JSON.parse(module.body)).toMatchObject({ moduleId: "demo.echo", callCount: 1 });
  });
});
