import { AllowAllAuthorizer, Executor, Identity, InMemoryAuditSink, Registry, compileBoundEntry, createAnnotations, createApprovalResult, type ApprovalHandler, type ApprovalRequest, type Context } from "apcore-js";
import request from "supertest";
import { describe, expect, it, vi } from "vitest";
import { asyncServe, serve } from "../../src/a2a/serve.js";

function makeModule(executed?: { count: number }) {
  return {
    description: "Echo module",
    inputSchema: { type: "object" },
    outputSchema: { type: "object" },
    execute() {
      if (executed) executed.count += 1;
      return { result: "ok" };
    },
  };
}

function sendMessage(app: Parameters<typeof request>[0], id: string, skillId: string) {
  return request(app).post("/").set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({
    jsonrpc: "2.0",
    id,
    method: "SendMessage",
    params: {
      message: {
        messageId: `msg-${id}`,
        role: "ROLE_USER",
        parts: [{ data: {} }],
        metadata: { skillId },
      },
    },
  });
}

const auth = {
  authenticate: (headers: Record<string, string>) =>
    headers.authorization === "Bearer fixture" ? new Identity("reviewer", "user") : null,
  securitySchemes: () => ({ bearer: { type: "http", scheme: "bearer" } }),
};
const authorizer = {
  authorize: () => ({ verdict: "allow" as const }),
  checkVisibility: () => ({ visible: true, accessHint: "allowed" as const }),
};

describe("A2A local startup and governance", () => {
  it("asyncServe requires readiness even before the host starts listening", async () => {
    const registry = new Registry();
    registry.register("echo", makeModule(), undefined, {});
    const auditSink = new InMemoryAuditSink();
    await expect(asyncServe(registry)).rejects.toThrow("remote-governance-ready");
    await expect(asyncServe(new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink }), { auth }))
      .rejects.toThrow("remote-governance-ready");
    await expect(asyncServe(registry, { governance: { authorizer, auditSink } }))
      .rejects.toThrow("authenticated requests");
    const app = await asyncServe(registry, { governance: { authorizer, auditSink }, auth });
    expect((await request(app).get("/.well-known/agent-card.json")).status).toBe(200);
    expect((await request(app).post("/").send({})).status).toBe(401);
  });

  it("does not read ambient host config while assembling the transport", async () => {
    vi.stubEnv("APCORE_CONFIG_FILE", "/missing-apcore-test-config.yml");
    try {
      const registry = new Registry();
      registry.register("echo", makeModule(), undefined, {});
      const app = await asyncServe(registry, {
        governance: { authorizer, auditSink: new InMemoryAuditSink() }, auth,
      });
      expect((await request(app).get("/.well-known/agent-card.json")).status).toBe(200);
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("rejects a permissive prebuilt Executor for non-loopback serve()", async () => {
    const registry = new Registry();
    registry.register("echo", makeModule(), undefined, {});
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer() });
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const exitSpy = vi.spyOn(process, "exit").mockImplementation((() => undefined) as never);
    try {
      serve(executor, { host: "0.0.0.0", port: 0 });
      await vi.waitFor(() => {
        expect(errorSpy).toHaveBeenCalledWith(expect.stringContaining("remote-governance-ready"));
      });
    } finally {
      errorSpy.mockRestore();
      exitSpy.mockRestore();
    }
  });

  it("stops admitting new requests after a serving BoundEntry is closed", async () => {
    const registry = new Registry();
    const executed = { count: 0 };
    registry.register(
      "echo",
      { ...makeModule(executed), annotations: createAnnotations({ readonly: true, openWorld: false }) },
      undefined,
      {},
    );
    const sink = new InMemoryAuditSink();
    const bound = compileBoundEntry(
      registry,
      {
        entryId: "a2a-bound",
        mode: "authorized",
        remote: true,
        audit: "required",
        allowedTargets: ["echo"],
      },
      Executor as never,
      { auditSink: sink, authorizer, identitySource: auth },
    );
    const app = await asyncServe(bound, { auth });
    const first = await sendMessage(app, "1", "echo");
    expect(first.body.error).toBeUndefined();
    expect(first.body.result?.task?.status?.state).toBe("TASK_STATE_COMPLETED");
    expect(executed.count).toBe(1);

    await bound.close();
    const second = await sendMessage(app, "2", "echo");
    expect(second.status).toBe(200);
    expect(executed.count).toBe(1);
    const rejectedState = second.body.result?.task?.status?.state;
    expect(
      second.body.error !== undefined || rejectedState === "TASK_STATE_CANCELED" || rejectedState === "TASK_STATE_FAILED",
    ).toBe(true);
  });
});

describe("A2A approval binding propagation", () => {
  it("passes Core's complete 9-field approval binding to the ApprovalHandler", async () => {
    const registry = new Registry();
    const executed = { count: 0 };
    registry.register(
      "demo.approved",
      {
        ...makeModule(executed),
        annotations: createAnnotations({ requiresApproval: true }),
      },
      undefined,
      {},
    );
    const requests: ApprovalRequest[] = [];
    const handler: ApprovalHandler = {
      async requestApproval(req) {
        requests.push(req);
        return createApprovalResult({ status: "approved", approvedBy: "test" });
      },
      async verifyApproval() {
        return { valid: false, status: "rejected" };
      },
      async consumeApproval() {
        return { consumed: false, status: "rejected" };
      },
    };
    const bound = compileBoundEntry(
      registry, { mode: "authorized", remote: true, audit: "required" }, Executor as never,
      { authorizer, auditSink: new InMemoryAuditSink(), approvalHandler: handler, identitySource: auth },
    );
    const app = await asyncServe(bound, { auth });
    const response = await sendMessage(app, "1", "demo.approved");
    expect(response.body.error).toBeUndefined();
    expect(executed.count).toBe(1);
    expect(requests).toHaveLength(1);
    const binding = requests[0]!.binding as unknown as Record<string, unknown>;
    expect(binding).toBeDefined();
    for (const field of [
      "registryNamespace",
      "resolvedModuleId",
      "moduleVersion",
      "versionSlot",
      "registrationGeneration",
      "callerId",
      "identityProjection",
      "canonicalArgsDigest",
      "digestEncodingVersion",
    ]) {
      expect(Object.hasOwn(binding, field), `missing binding field ${field}`).toBe(true);
    }
    expect(binding.resolvedModuleId).toBe("demo.approved");
    expect(typeof binding.canonicalArgsDigest).toBe("string");
    expect(typeof binding.registrationGeneration).toBe("number");
    expect(typeof binding.digestEncodingVersion).toBe("string");
  });
});

describe("A2A remote entry modes", () => {
  it("rejects a compiled Public entry until transport limits are available", async () => {
    const registry = new Registry();
    registry.register("echo", {
      ...makeModule(), annotations: createAnnotations({ readonly: true, openWorld: false }),
    }, undefined, {});
    const bound = compileBoundEntry(
      registry,
      { mode: "public", remote: true, allowedTargets: ["echo"], audit: "required",
        publicCatalogueState: "exact_public_readonly", publicOpenWorld: false },
      Executor as never,
      { auditSink: new InMemoryAuditSink() },
    );
    await expect(asyncServe(bound, { auth })).rejects.toThrow("required Public request limits");
  });

  it("admits only a verified tenant and passes it to Core", async () => {
    const registry = new Registry();
    const dispatches: unknown[] = [];
    registry.register("tenant.echo", {
      ...makeModule(),
      execute(_args: unknown, context?: Context) {
        dispatches.push(context?.identity?.attrs["partition_id"]);
        return { result: "ok" };
      },
    }, undefined, {});
    const tenantAuth = {
      ...auth,
      authenticate: (headers: Record<string, string>) => {
        if (headers.authorization === "Bearer identified") {
          return new Identity("reviewer", "user", [], { partition_id: "tenant-a" });
        }
        return auth.authenticate(headers);
      },
    };
    const bound = compileBoundEntry(
      registry,
      { mode: "authorized", remote: true, multiTenant: true, hasPartitionSource: true, audit: "required" },
      Executor as never,
      { auditSink: new InMemoryAuditSink(), authorizer, identitySource: tenantAuth },
    );
    const app = await asyncServe(bound, { auth: tenantAuth });
    expect((await sendMessage(app, "1", "tenant.echo")).status).toBe(403);
    expect(dispatches).toEqual([]);
    const accepted = await sendMessage(app, "2", "tenant.echo").set("Authorization", "Bearer identified");
    expect(accepted.body.result?.task?.status?.state).toBe("TASK_STATE_COMPLETED");
    expect(dispatches).toEqual(["tenant-a"]);
  });

  it("returns the pending status and public Core correlation reference on the wire", async () => {
    const registry = new Registry();
    const executed = { count: 0 };
    registry.register("needs.approval", {
      ...makeModule(executed), annotations: createAnnotations({ requiresApproval: true }),
    }, undefined, {});
    const handler: ApprovalHandler = {
      async requestApproval() {
        return createApprovalResult({ status: "pending", approvalId: "private-fixture", auditId: "public-reference" });
      },
      async verifyApproval() { return { valid: false, status: "rejected" }; },
      async consumeApproval() { return { consumed: false, status: "rejected" }; },
    };
    const bound = compileBoundEntry(
      registry, { mode: "authorized", remote: true, audit: "required" }, Executor as never,
      {
        authorizer, identitySource: auth, auditSink: new InMemoryAuditSink(), approvalHandler: handler,
        approvalAuditCoordinator: {
          async confirmApprovalAudit() { return { confirmed: true, gateState: "confirmed" }; },
        },
      },
    );
    const app = await asyncServe(bound, { auth });
    const result = await sendMessage(app, "1", "needs.approval");
    const task = result.body.result?.task;
    expect(task?.status?.state).toBe("TASK_STATE_INPUT_REQUIRED");
    expect(task?.metadata?.apcore?.approval_correlation_id).toBe("public-reference");
    expect(JSON.stringify(task)).not.toContain("private-fixture");
    const fetched = await request(app).post("/").set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({
      jsonrpc: "2.0", id: "fetch-task", method: "GetTask", params: { id: task.id },
    });
    expect(fetched.body.result?.metadata?.apcore?.approval_correlation_id).toBe("public-reference");
    expect(executed.count).toBe(0);
  });
});
