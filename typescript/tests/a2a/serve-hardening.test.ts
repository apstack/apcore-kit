import { AllowAllAuthorizer, Executor, Identity, InMemoryAuditSink, Registry, compileBoundEntry, createAnnotations, createApprovalResult, type ApprovalHandler, type ApprovalRequest } from "apcore-js";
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
        mode: "public",
        remote: true,
        audit: "required",
        sinkPresent: true,
        publicCatalogueState: "exact_public_readonly",
        publicOpenWorld: false,
        allowedTargets: ["echo"],
      },
      Executor as never,
      { auditSink: sink },
    );
    const app = await asyncServe(bound);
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
    const executor = new Executor({
      registry,
      authorizer,
      auditSink: new InMemoryAuditSink(),
      approvalHandler: handler,
    });
    const app = await asyncServe(executor, { auth });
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
