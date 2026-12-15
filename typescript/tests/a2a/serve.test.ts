import { remoteTestEntry } from "../fixtures/remote-entry.js";
import { InMemoryPushNotificationStore } from "@a2a-js/sdk/server";
import { Executor, Identity, InMemoryAuditSink, Registry } from "apcore-js";
import { describe, it, expect, vi } from "vitest";
import request from "supertest";
import { resolveRegistryAndExecutor, asyncServe } from "../../src/a2a/serve.js";

function makeRegistry(modules: string[] = ["echo"]) {
  return {
    list: () => modules,
    getDefinition: (id: string) =>
      modules.includes(id)
        ? { module_id: id, description: `Module ${id}`, input_schema: { type: "object" } }
        : null,
  };
}

function makeExecutor(registry?: ReturnType<typeof makeRegistry>) {
  const reg = registry ?? makeRegistry();
  return {
    callAsync: vi.fn().mockResolvedValue({ result: "ok" }),
    registry: reg,
  };
}

const auth = {
  authenticate: (headers: Record<string, string>) =>
    headers.authorization === "Bearer fixture" ? new Identity("reviewer", "user") : null,
  securitySchemes: () => ({ bearer: { type: "http", scheme: "bearer" } }),
};

function governedFixture(empty = false) {
  const registry = new Registry();
  const execute = vi.fn(() => ({ result: "ok" }));
  if (!empty) {
    registry.register("echo", { description: "Echo", inputSchema: { type: "object" }, outputSchema: { type: "object" }, execute });
  }
  const bound = remoteTestEntry(registry, { identitySource: auth });
  return { bound, registry, execute };
}

describe("resolveRegistryAndExecutor", () => {
  it("resolves executor with callAsync", () => {
    const executor = makeExecutor();
    const result = resolveRegistryAndExecutor(executor);
    expect(result.executor).toBe(executor);
    expect(result.registry).toBe(executor.registry);
  });

  it("throws if executor has no .registry", () => {
    const executor = { callAsync: vi.fn() };
    expect(() => resolveRegistryAndExecutor(executor)).toThrow(TypeError);
  });

  it("resolves registry with list and getDefinition", () => {
    const registry = makeRegistry();
    const result = resolveRegistryAndExecutor(registry);
    expect(result.registry).toBe(registry);
  });

  it("throws for invalid object", () => {
    expect(() => resolveRegistryAndExecutor({})).toThrow(TypeError);
    expect(() => resolveRegistryAndExecutor("string")).toThrow(TypeError);
  });
});

describe("asyncServe", () => {
  it("can enable 1.3 input media validation before executing a skill", async () => {
    const { bound, execute } = governedFixture();
    const app = await asyncServe(bound, { auth, validateInputModes: true });
    const send = (mediaType: string) => request(app).post("/").set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({
      jsonrpc: "2.0", id: "media", method: "SendMessage", params: {
        message: { messageId: "input", role: "ROLE_USER", metadata: { skillId: "echo" },
          parts: [{ data: {}, mediaType }] },
      },
    });
    const incompatible = await send("image/gif");
    expect(incompatible.status).toBe(200);
    expect(incompatible.body.error).toMatchObject({ message: expect.stringContaining("image/gif") });
    expect(execute).not.toHaveBeenCalled();
    const accepted = await send("text/plain");
    expect(accepted.body.result).toBeDefined();
    expect(execute).toHaveBeenCalledTimes(1);
  });

  it("passes push configuration operations to the supplied SDK store", async () => {
    const pushNotificationStore = new InMemoryPushNotificationStore();
    const save = vi.spyOn(pushNotificationStore, "save");
    const app = await asyncServe(governedFixture().bound, { auth, pushNotificationStore });
    const card = await request(app).get("/.well-known/agent-card.json");
    expect(card.body.capabilities.pushNotifications).toBe(true);
    const rpc = (method: string, params: Record<string, unknown>) => request(app).post("/")
      .set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({ jsonrpc: "2.0", id: method, method, params });
    const sent = await rpc("SendMessage", {
      message: { messageId: "input", role: "ROLE_USER", parts: [{ text: "{}" }], metadata: { skillId: "echo" } },
    });
    const taskId = sent.body.result.task.id;
    const url = "https://example.invalid/hook";
    const stored = await rpc("CreateTaskPushNotificationConfig", { taskId, url });
    expect(stored.body.result).toMatchObject({ url });
    expect(save).toHaveBeenCalledWith(taskId, expect.anything(), expect.objectContaining({ url }));
  });

  it("returns an Express app from a verified bound entry", async () => {
    const app = await asyncServe(governedFixture().bound, { auth });
    expect(app).toBeDefined();
    expect(typeof app.listen).toBe("function");
  });

  it("rejects an unbound executor even with authentication and audit configured", async () => {
    const { registry } = governedFixture();
    const executor = new Executor({ registry, authorizer: { authorize: () => ({ verdict: "allow" }) }, auditSink: new InMemoryAuditSink() });
    await expect(asyncServe(Object.assign(registry, { executor }), { auth })).rejects.toThrow("BoundEntry");
  });

  it("throws ValueError for zero modules", async () => {
    await expect(asyncServe(governedFixture(true).bound, { auth })).rejects.toThrow("zero modules");
  });

  it("throws TypeError for invalid auth protocol", async () => {
    await expect(
      asyncServe(governedFixture().bound, { auth: {} as any }),
    ).rejects.toThrow("auth missing required methods");
  });

  it("throws TypeError for invalid taskStore protocol", async () => {
    await expect(
      asyncServe(governedFixture().bound, { auth, taskStore: {} as any }),
    ).rejects.toThrow("taskStore missing required methods");
  });

  it("rejects an incomplete push notification store during setup", async () => {
    await expect(asyncServe(governedFixture().bound, { auth, pushNotificationStore: {} as never }))
      .rejects.toThrow("pushNotificationStore missing required methods: save, load, delete");
  });

  it("accepts valid auth and taskStore", async () => {
    const { bound } = governedFixture();
    const taskStore = {
      save: vi.fn(),
      load: vi.fn(),
    };
    const app = await asyncServe(bound, { auth, taskStore });
    expect(app).toBeDefined();
  });

  it("uses metadata fallbacks", async () => {
    const { registry, bound } = governedFixture();
    Object.assign(registry, { config: { project: { name: "my-agent", version: "2.0.0", description: "My agent" } } });
    const app = await asyncServe(bound, { auth });
    const card = await request(app).get("/.well-known/agent-card.json");
    expect(card.body).toMatchObject({ name: "my-agent", version: "2.0.0", description: "My agent" });
  });
});
