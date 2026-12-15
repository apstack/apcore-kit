import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  AllowAllAuthorizer,
  InMemoryAuditSink,
  createInjectKey,
  type ResourceFactory,
  type UnitOfWorkFactory,
  type AdmissionGuard,
  type OutcomeObserver,
} from "apcore-js";
import { APCoreApp, createApp } from "../../src/app/index.js";
import { Config } from "../../src/config/index.js";

const inputSchema = { type: "object", properties: { name: { type: "string" } } };
const outputSchema = { type: "object" };

function writeAcl(root: string): void {
  mkdirSync(join(root, "acl"), { recursive: true });
  writeFileSync(
    join(root, "acl", "global_acl.yaml"),
    "default_effect: deny\nrules:\n  - callers: ['@external']\n    targets: ['demo.greet']\n    effect: allow\n",
  );
}

function registerGreet(app: APCoreApp, executed?: { count: number }): void {
  app.registry.register("demo.greet", {
    description: "Greet",
    inputSchema,
    outputSchema,
    execute() {
      if (executed) executed.count += 1;
      return { ok: true };
    },
  });
}

describe("createApp configured ACL root sources", () => {
  it("uses an env-overridden acl.root (APCORE_ACL_ROOT) to build an authorizer", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-app-env-acl-"));
    try {
      writeAcl(root);
      const config = Config.load({ env: { APCORE_ACL_ROOT: join(root, "acl") } });
      expect(config.get("acl.root")).toBe(join(root, "acl"));
      expect(config.getConfigured("acl.root")).toBe(join(root, "acl"));
      const app = await createApp({ config, auditSink: new InMemoryAuditSink(), registerSysModules: false });
      try {
        expect(app.authorizer).not.toBeNull();
        registerGreet(app);
        await expect(app.executor.call("demo.greet", {})).resolves.toEqual({ ok: true });
        await expect(app.executor.call("other.secret", {})).rejects.toBeDefined();
      } finally {
        await app.close();
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("uses a programmatically set acl.root via Config.set", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-app-set-acl-"));
    try {
      writeAcl(root);
      const config = new Config({});
      config.set("acl.root", join(root, "acl"));
      expect(config.getConfigured("acl.root")).toBe(join(root, "acl"));
      const app = await createApp({ config, auditSink: new InMemoryAuditSink(), registerSysModules: false });
      try {
        expect(app.authorizer).not.toBeNull();
      } finally {
        await app.close();
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("fails closed when APCORE_ACL_ROOT points at a missing policy", async () => {
    const config = Config.load({ env: { APCORE_ACL_ROOT: "/tmp/kit-absent-acl-policy" } });
    await expect(
      createApp({ config, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});

describe("retired config keys across config sources", () => {
  it.each(["pipeline", "middleware", "mcp.pipeline", "mcp.middleware"])(
    "rejects %s written via Config.set()",
    async (retiredKey) => {
      const config = new Config({});
      config.set(retiredKey, []);
      await expect(
        createApp({ config, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
      ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining(retiredKey) });
    },
  );

  it.each([
    ["APCORE_PIPELINE_STRATEGY", "pipeline"],
    ["APCORE_MIDDLEWARE_ENABLED", "middleware"],
    ["APCORE_MCP_PIPELINE", "mcp.pipeline"],
    ["APCORE_MCP_MIDDLEWARE", "mcp.middleware"],
  ] as const)("rejects %s env override as %s", async (envKey, retiredKey) => {
    const config = Config.load({ env: { [envKey]: "custom" } });
    await expect(
      createApp({ config, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining(retiredKey) });
  });

  it.each([
    ["pipeline", { apcore: { pipeline: { strategy: "custom" } } }],
    ["middleware", { apcore: { middleware: [] } }],
    ["mcp.pipeline", { apcore: { mcp: { pipeline: null } } }],
    ["mcp.middleware", { apcore: { mcp: { middleware: [] } } }],
  ] as const)("rejects apcore-rooted programmatic config for %s", async (retiredKey, data) => {
    const config = new Config(data as Record<string, unknown>);
    await expect(
      createApp({ config, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining(retiredKey) });
  });
});

describe("app.executor freezes extensions after execution", () => {
  it("rejects app.use() after a call through app.executor", async () => {
    const app = await APCoreApp.local();
    try {
      registerGreet(app);
      await app.executor.callAsync("demo.greet", { name: "a" });
      expect(() => app.use({ observe() {} })).toThrow(/after execution/i);
    } finally {
      await app.close();
    }
  });
});

describe("required audit cannot be downgraded by auditFailurePolicy", () => {
  it("aborts before dispatch when audit='required' and the sink refuses confirmation", async () => {
    const executed = { count: 0 };
    const app = await createApp({
      config: new Config({}),
      authorizer: new AllowAllAuthorizer(),
      audit: "required",
      auditSink: new InMemoryAuditSink({ acknowledge: false }),
      auditFailurePolicy: "fail_open",
      registerSysModules: false,
    });
    try {
      registerGreet(app, executed);
      const outcome = await app.invoke("demo.greet", { name: "a" });
      expect(outcome.status).toBe("failed");
      expect(outcome.error?.code).toBe("AUDIT_RESERVATION_FAILED");
      expect(executed.count).toBe(0);
    } finally {
      await app.close();
    }
  });
});

describe("createApp extension graph validation and APCoreApp.bind inheritance", () => {
  function buildExtensions() {
    const cfgKey = createInjectKey("cfg");
    const dbKey = createInjectKey("db");
    const txKey = createInjectKey("tx");
    const events: string[] = [];
    const cfgFactory = {
      injectKey: cfgKey,
      dependsOn: [],
      async open() {
        events.push("cfg.open");
        return { value: { cfg: true }, close() {} };
      },
    } as unknown as ResourceFactory;
    const dbFactory = {
      injectKey: dbKey,
      dependsOn: [cfgKey],
      async open() {
        events.push("db.open");
        return { value: { db: true }, close() {} };
      },
    } as unknown as ResourceFactory;
    const uowFactory = {
      injectKey: txKey,
      dependsOn: [dbKey],
      async begin() {
        return {
          value: { tx: true },
          commit: async () => ({ state: "committed" as const }),
          rollback: async () => ({ state: "rolled_back" as const }),
        };
      },
    } as unknown as UnitOfWorkFactory;
    const guard = {
      acquire() {
        return { recordOutcome() {}, releaseCapacity() {} };
      },
    } as AdmissionGuard;
    const observer = { observe() {} } as OutcomeObserver;
    return { events, cfgKey, dbKey, cfgFactory, dbFactory, uowFactory, guard, observer };
  }

  it("topologically sorts constructor resourceFactories", async () => {
    const ext = buildExtensions();
    const app = await createApp({
      config: new Config({}),
      localZeroConfig: true,
      auditDisabled: true,
      registerSysModules: false,
      resourceFactories: [ext.dbFactory, ext.cfgFactory],
      unitOfWorkFactory: ext.uowFactory,
      admissionGuards: [ext.guard],
      outcomeObservers: [ext.observer],
    });
    try {
      const governed = app.executor.governedConfig as unknown as {
        resourceFactories: ResourceFactory[];
      };
      expect(governed.resourceFactories.map((f) => f.injectKey.name)).toEqual(["cfg", "db"]);
    } finally {
      await app.close();
    }
  });

  it("rejects missing and cyclic constructor resourceFactory dependencies with CONFIG_INVALID", async () => {
    const missingKey = createInjectKey("missing");
    const missingFactory = {
      injectKey: createInjectKey("db"),
      dependsOn: [missingKey],
      async open() {
        return { value: {}, close() {} };
      },
    } as unknown as ResourceFactory;
    await expect(
      createApp({
        config: new Config({}),
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
        resourceFactories: [missingFactory],
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });

    const aKey = createInjectKey("a");
    const bKey = createInjectKey("b");
    const a = {
      injectKey: aKey,
      dependsOn: [bKey],
      async open() { return { value: {}, close() {} }; },
    } as unknown as ResourceFactory;
    const b = {
      injectKey: bKey,
      dependsOn: [aKey],
      async open() { return { value: {}, close() {} }; },
    } as unknown as ResourceFactory;
    await expect(
      createApp({
        config: new Config({}),
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
        resourceFactories: [a, b],
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("bind() inherits registered guards, factories, UoW, observers, and normalizers", async () => {
    const ext = buildExtensions();
    const app = await createApp({
      config: new Config({}),
      localZeroConfig: true,
      auditDisabled: true,
      registerSysModules: false,
      resourceFactories: [ext.dbFactory, ext.cfgFactory],
      unitOfWorkFactory: ext.uowFactory,
      admissionGuards: [ext.guard],
      outcomeObservers: [ext.observer],
    });
    try {
      app.use((_mid: string, inputs: Record<string, unknown>) => ({ ...inputs, normalized: true }));
      const sink = new InMemoryAuditSink();
      const bound = app.bind(
        {
          entryId: "bound-inherit",
          mode: "public",
          remote: true,
          sinkPresent: true,
          publicCatalogueState: "exact_public_readonly",
          publicOpenWorld: false,
          allowedTargets: ["demo.greet"],
        },
        { auditSink: sink },
      );
      const governed = bound.executor.governedConfig as unknown as {
        admissionGuards: unknown[];
        resourceFactories: ResourceFactory[];
        unitOfWorkFactory: unknown;
        outcomeObservers: unknown[];
        normalizers: unknown[];
      };
      expect(governed.admissionGuards).toContain(ext.guard);
      expect(governed.resourceFactories.map((f) => f.injectKey.name)).toEqual(["cfg", "db"]);
      expect(governed.unitOfWorkFactory).toBe(ext.uowFactory);
      expect(governed.outcomeObservers).toContain(ext.observer);
      expect(governed.normalizers).toHaveLength(1);
      await bound.close();
    } finally {
      await app.close();
    }
  });
});

describe("shutdown failure phases", () => {
  it("closes owned tasks and resources even when the event flush rejects", async () => {
    const releaseExporter = vi.fn(async () => {});
    const app = await createApp({
      enableAsyncTasks: true,
      enableEvents: true,
      usageExporter: { export() {}, shutdown: releaseExporter },
    });
    const reaper = await app.asyncTaskManager!.startReaper();
    const eventFlush = vi.spyOn(app.eventEmitter!, "shutdown").mockRejectedValueOnce(new Error("flush failed"));
    try {
      const report = await app.shutdown();
      expect(report).toMatchObject({ status: "failed", error: { phase: "event_flush" } });
      expect(releaseExporter).toHaveBeenCalledTimes(1);
      expect(() => app.asyncTaskManager!.startReaper()).toThrow("Task manager is shut down");
      await app.close();
      expect(releaseExporter).toHaveBeenCalledTimes(1);
    } finally {
      eventFlush.mockRestore();
      await reaper.stop();
    }
  });

  it("reports resource release failures as shutdown, not event_flush or a flush timeout", async () => {
    const app = await createApp({
      config: new Config({}),
      localZeroConfig: true,
      auditDisabled: true,
      registerSysModules: false,
      enableEvents: true,
      usageExporter: {
        export() {},
        async shutdown() {
          throw new Error("exporter shutdown failed");
        },
      },
    });
    const report = await app.shutdown();
    expect(report.status).toBe("failed");
    expect(report.eventFlush).toBe("completed");
    expect(report.error).toMatchObject({ phase: "shutdown", code: "GENERAL_INTERNAL_ERROR" });
  });
});
