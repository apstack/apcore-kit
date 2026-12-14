/**
 * Tests for Kit 0.3 retired `mcp.middleware` config guard and resolveExecutor validation.
 */

import { describe, expect, it } from "vitest";
import { AllowAllAuthorizer, Executor, InMemoryAuditSink, Registry, type OutcomeObserver } from "apcore-js";
import { resolveExecutor } from "../../src/mcp/index.js";
import { buildMiddlewareFromConfig } from "../../src/mcp/middleware-builder.js";

describe("buildMiddlewareFromConfig() (Kit 0.3 retirement guard)", () => {
  it("returns empty array for empty or undefined input", async () => {
    await expect(buildMiddlewareFromConfig([])).resolves.toEqual([]);
    await expect(buildMiddlewareFromConfig(undefined)).resolves.toEqual([]);
  });

  it.each([
    [{ type: "retry" }],
    [{ type: "logging" }],
    [{ type: "error_history" }],
    [{ type: "circuit_breaker" }],
    [{ type: "bogus" }],
  ])("fails closed with CONFIG_INVALID for retired declarative middleware %j", async (entries) => {
    await expect(buildMiddlewareFromConfig(entries)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("mcp.middleware"),
    });
  });
});

describe("resolveExecutor() with OutcomeObservers", () => {
  it("resolves an Executor and rejects retired legacy middleware option", async () => {
    const registry = new Registry();
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    expect(await resolveExecutor(executor)).toBe(executor);
    await expect(
      resolveExecutor(executor, { middleware: [{ type: "retry" }] } as never),
    ).rejects.toThrow(/retired|OutcomeObserver/i);
  });

  it("supports attaching typed OutcomeObservers to the resolved Executor", async () => {
    const registry = new Registry();
    await registry.register("demo.ping", {
      description: "ping",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute: () => ({ pong: true }),
    });
    const observed: string[] = [];
    const obs: OutcomeObserver = {
      observe(ev) {
        observed.push((ev as { moduleId: string }).moduleId);
      },
    };
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [obs],
    });
    const resolved = await resolveExecutor(executor);
    await resolved.call("demo.ping", {});
    expect(observed).toEqual(["demo.ping"]);
  });
});
