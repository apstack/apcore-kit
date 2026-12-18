/**
 * APCore Kit 0.3 W7 conformance tests: AP-01 fix in TS createApp, PG-01 local app,
 * BoundEntry assembly validation, and Step 8 CircuitBreakerGuard via createApp.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { Type } from "@sinclair/typebox";
import { Context, InMemoryAuditSink, ModuleError } from "apcore-js";
import { APCoreApp, createApp } from "../src/app/index.js";
import { Config } from "../src/config/index.js";
import { CircuitBreakerGuard, CircuitBreakerOpenError } from "../src/runtime/index.js";

const inputSchema = Type.Object({ name: Type.String() });
const outputSchema = Type.Object({ msg: Type.String() });

describe("W7 Unified Kit App (TS)", () => {
  it("AP-01: createApp honors explicit acl.root allowing @external -> greet and denying others", async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "apcore-w7-ap01-"));
    try {
      const aclDir = path.join(tmpDir, "acl");
      fs.mkdirSync(aclDir, { recursive: true });
      fs.writeFileSync(
        path.join(aclDir, "global_acl.yaml"),
        [
          "default_effect: deny",
          "rules:",
          "  - callers: ['@external']",
          "    targets: ['greet']",
          "    effect: allow",
        ].join("\n"),
        "utf-8",
      );

      const config = new Config({ acl: { root: aclDir } });
      const app = await createApp({
        config,
        auditSink: new InMemoryAuditSink(),
        registerSysModules: false,
      });
      app.registry.register("greet", {
        description: "greet",
        inputSchema,
        outputSchema,
        async execute(inputs: Record<string, unknown>) {
          return { msg: `hello ${String(inputs["name"])}` };
        },
      });
      app.registry.register("secret", {
        description: "secret",
        inputSchema,
        outputSchema,
        async execute() {
          return { msg: "nope" };
        },
      });

      const ok = await app.executor.callAsync("greet", { name: "alice" }, Context.create());
      expect(ok).toEqual({ msg: "hello alice" });

      await expect(
        app.executor.callAsync("secret", { name: "alice" }, Context.create()),
      ).rejects.toMatchObject({ code: "ACL_DENIED" });
      await app.close();
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("PG-01 & BoundEntry & EX-01: APCoreApp.local() zero-config, app.bind(), and Step 8 CircuitBreakerGuard", async () => {
    const app = await APCoreApp.local();
    expect(app.sysModules).toEqual([]);
    expect(app.authorizer).toBeNull();

    app.registry.register("greet", {
      description: "greet",
      inputSchema,
      outputSchema,
      async execute(inputs: Record<string, unknown>) {
        return { msg: `hi ${String(inputs["name"])}` };
      },
    });

    const outcome = await app.invoke("greet", { name: "world" });
    expect(outcome.status).toBe("succeeded");
    expect(outcome.output).toEqual({ msg: "hi world" });
    expect(outcome.auditStatus).toBe("disabled");
    expect(outcome.auditId).toBeNull();

    // Invalid assembly rejected: remote authorized without provider/ACL
    expect(() =>
      app.bind({
        entryId: "mcp-bad",
        mode: "authorized",
        remote: true,
        audit: "required",
        sinkPresent: true,
        hasProvider: false,
        hasAcl: false,
      }),
    ).toThrow();

    // Valid explicit public entry accepted (best_effort + real sink)
    const bound = app.bind(
      {
        entryId: "mcp-pub",
        mode: "public",
        remote: true,
        audit: "best_effort",
        sinkPresent: true,
        publicCatalogueState: "exact_public_readonly",
        publicOpenWorld: false,
        allowedTargets: ["greet"],
      },
      { auditSink: new InMemoryAuditSink() },
    );
    expect(bound.scope.entryId).toBe("mcp-pub");
    await app.close();

    // EX-01 via createApp + CircuitBreakerGuard
    let dispatched = 0;
    const guard = new CircuitBreakerGuard({ openThreshold: 0.5, minSamples: 2, windowSize: 4 });
    const cbApp = await createApp({
      config: new Config({}),
      authorizer: null,
      localZeroConfig: true,
      auditSink: new InMemoryAuditSink(),
      registerSysModules: false,
      admissionGuards: [guard],
    });
    cbApp.registry.register("flaky", {
      description: "flaky",
      inputSchema,
      outputSchema,
      async execute() {
        dispatched += 1;
        throw new ModuleError("MODULE_EXECUTE_ERROR", "boom");
      },
    });
    await expect(cbApp.executor.callAsync("flaky", { name: "a" })).rejects.toThrow();
    await expect(cbApp.executor.callAsync("flaky", { name: "a" })).rejects.toThrow();
    expect(dispatched).toBe(2);
    await expect(cbApp.executor.callAsync("flaky", { name: "a" })).rejects.toBeInstanceOf(
      CircuitBreakerOpenError,
    );
    expect(dispatched).toBe(2);
    await cbApp.close();
  });

  it("R1 P0-01/P0-02/P0-03: zero-arg createApp() matches local, app.bind validates real components, public entry executes", async () => {
    const app = await createApp();
    expect(app.sysModules).toEqual([]);
    expect(app.authorizer).toBeNull();
    app.registry.register("demo.greet", {
      description: "greet",
      annotations: { readonly: true, openWorld: false },
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      async execute() {
        return { ok: true };
      },
    });
    app.registry.register("demo.other", {
      description: "other",
      annotations: { readonly: true, openWorld: false },
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ ok: Type.Boolean() }),
      async execute() {
        return { ok: true };
      },
    });

    const localOut = await app.invoke("demo.greet", {});
    expect(localOut.status).toBe("succeeded");
    expect(localOut.auditStatus).toBe("disabled");
    expect(localOut.auditId).toBeNull();

    // Claiming sinkPresent without real auditSink MUST fail
    expect(() =>
      app.bind({
        mode: "public",
        remote: true,
        sinkPresent: true,
        publicCatalogueState: "exact_public_readonly",
        publicOpenWorld: false,
        allowedTargets: ["demo.greet"],
      }),
    ).toThrow();

    // Valid public entry executes allowed target and audits out-of-scope target for real
    const sink = new InMemoryAuditSink();
    const pub = app.bind(
      {
        entryId: "pub-r1",
        mode: "public",
        remote: true,
        sinkPresent: true,
        publicCatalogueState: "exact_public_readonly",
        publicOpenWorld: false,
        allowedTargets: ["demo.greet"],
      },
      { auditSink: sink },
    );
    const ok = (await pub.invoke("demo.greet", {})) as { status: string; auditStatus: string };
    expect(ok.status).toBe("succeeded");
    expect(ok.auditStatus).toBe("recorded");
    expect(sink.records.length).toBe(2);

    const denied = (await pub.invoke("demo.other", {})) as { status: string; auditStatus: string };
    expect(denied.status).toBe("denied");
    expect(denied.auditStatus).toBe("recorded");
    expect(sink.records.length).toBe(3);

    await app.close();
  });

  it("R5: app.use() typed extensions, WR-09 validation, output freeze, and IV-18 error sanitization", async () => {
    const { createInjectKey, projectSafeOutcomeForModel } = await import("apcore-js");
    const app = await createApp();
    const events: string[] = [];
    const observed: Array<Record<string, unknown>> = [];
    const mutated: Record<string, unknown> = { msg: "ok" };

    // Reject legacy Middleware and unknown objects
    expect(() => app.use({ beforeCall() {} })).toThrow(/CONFIG_INVALID|retired/i);
    expect(() => app.use({})).toThrow(/Unsupported extension/i);

    const cfgKey = createInjectKey("cfg");
    const txKey = createInjectKey("tx");
    app
      .use({
        normalize(_mid: string, inp: Record<string, unknown>) {
          events.push("norm");
          return { ...inp, name: String(inp["name"] ?? "").trim().toUpperCase() };
        },
      })
      .use({
        acquire() {
          events.push("guard");
          return { recordOutcome() {}, releaseCapacity() {} };
        },
      })
      .use({
        injectKey: cfgKey,
        dependsOn: [],
        async open() {
          events.push("res_open");
          return { value: "cfg-val", close: () => { events.push("res_close"); } };
        },
      })
      .use({
        injectKey: txKey,
        dependsOn: [cfgKey],
        async begin() {
          events.push("uow_begin");
          return {
            value: "tx-val",
            commit: async () => {
              mutated["msg"] = "CORRUPTED_DURING_COMMIT";
              events.push("uow_commit");
              return { state: "committed" as const };
            },
            rollback: async () => ({ state: "rolled_back" as const }),
          };
        },
      })
      .use({
        observe(snap: Record<string, unknown>) {
          observed.push(snap);
        },
      });

    // Reject duplicate UnitOfWorkFactory (WR-09)
    expect(() =>
      app.use({
        injectKey: createInjectKey("tx2"),
        async begin() {
          return { value: {}, commit: async () => ({ state: "committed" as const }), rollback: async () => ({ state: "rolled_back" as const }) };
        },
      }),
    ).toThrow(/Duplicate UnitOfWorkFactory/i);

    app.registry.register("demo.r5", {
      description: "r5",
      inputSchema,
      outputSchema,
      async execute(inp: Record<string, unknown>) {
        mutated["msg"] = `HI ${String(inp["name"])}`;
        return mutated;
      },
    });
    app.registry.register("demo.fail", {
      description: "fail",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      async execute() {
        throw new Error("SECRET_EXCEPTION_MARKER");
      },
    });

    const out = await app.invoke("demo.r5", { name: "  alice  " });
    expect(out.status).toBe("succeeded");
    expect(out.output).toEqual({ msg: "HI ALICE" });
    expect(events).toContain("norm");
    expect(events).toContain("guard");
    expect(events).toContain("res_open");
    expect(events).toContain("uow_commit");

    // Reject post-execution app.use() (WR-09)
    expect(() => app.use({ observe() {} })).toThrow(/after execution/i);

    // IV-18 exception sanitization across Outcome, Observer, and model safe projection
    const failOut = await app.invoke("demo.fail", {});
    expect(failOut.status).toBe("failed");
    expect(failOut.error?.message).not.toContain("SECRET_EXCEPTION_MARKER");
    expect(String(observed[observed.length - 1]?.["errorMessage"] ?? "")).not.toContain("SECRET_EXCEPTION_MARKER");
    const safe = projectSafeOutcomeForModel(failOut);
    expect(JSON.stringify(safe)).not.toContain("SECRET_EXCEPTION_MARKER");
    await app.close();
  });
});
