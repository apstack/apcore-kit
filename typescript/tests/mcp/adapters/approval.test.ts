import { Context, createApprovalRequest, type ApprovalBinding } from "apcore-js";
import { canonicalizeAuthorityScope, createApprovalScope } from "apcore-js/core";
import { describe, it, expect, vi } from "vitest";
import {
  ElicitationApprovalHandler,
  StorageBackedApprovalHandler,
} from "../../../src/mcp/adapters/approval.js";
import { InMemoryApprovalStore } from "../../../src/mcp/approval-store.js";
import { runApprovalInvocation } from "../../../src/mcp/approval-reply.js";
import { MCP_ELICIT_KEY } from "../../../src/mcp/helpers.js";

describe("ElicitationApprovalHandler", () => {
  const handler = new ElicitationApprovalHandler();

  it("returns rejected when context is null", async () => {
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: null,
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("No context");
  });

  it("returns rejected when context.data is missing", async () => {
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: {},
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("No context");
  });

  it("returns rejected when elicit callback is absent", async () => {
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: {} },
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("No elicitation callback");
  });

  it("returns approved when elicit callback returns accept", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept" });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      description: "Run the test",
      arguments: { key: "value" },
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("approved");
    expect(elicitFn).toHaveBeenCalledTimes(1);
    const message = elicitFn.mock.calls[0][0] as string;
    expect(message).toContain("test.module");
    expect(message).toContain("Run the test");
    expect(message).toContain("key");
  });

  it("returns rejected when elicit callback returns decline", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "decline" });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("decline");
  });

  it("returns rejected when elicit callback returns cancel", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "cancel" });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("cancel");
  });

  it("returns rejected when elicit callback returns null", async () => {
    const elicitFn = vi.fn().mockResolvedValue(null);
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("no response");
  });

  it("returns rejected when elicit callback throws", async () => {
    const elicitFn = vi.fn().mockRejectedValue(new Error("network error"));
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("rejected");
    expect(result.reason).toContain("failed");
  });

  it("sends a non-empty approval schema to the elicit callback", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept", content: {} });
    await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(elicitFn).toHaveBeenCalledTimes(1);
    const schema = elicitFn.mock.calls[0][1] as Record<string, unknown>;
    expect(schema).toBeTruthy();
    expect(schema.type).toBe("object");
    expect(schema.properties).toHaveProperty("approve");
  });

  it("returns rejected when accept carries content.approve=false", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept", content: { approve: false } });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("rejected");
  });

  it("returns approved when accept carries content.approve=true", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept", content: { approve: true } });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });

    expect(result.status).toBe("approved");
  });

  it("does not verify or consume credentials for immediate elicitation", async () => {
    expect(await handler.verifyApproval()).toMatchObject({ valid: false, status: "rejected" });
    expect(await handler.consumeApproval()).toMatchObject({ consumed: false, status: "rejected" });
  });
});

describe("StorageBackedApprovalHandler", () => {
  const binding: ApprovalBinding = {
    registryNamespace: "test-registry",
    resolvedModuleId: "test.module",
    moduleVersion: "1.2.3",
    versionSlot: "1.2.3",
    registrationGeneration: 1,
    callerId: null,
    identityProjection: null,
    canonicalArgsDigest: "a".repeat(64),
    scope: createApprovalScope({
      entryId: "mcp", partitionId: "default",
      authorityScope: canonicalizeAuthorityScope({}), approvalRequirementDigest: "test-policy",
    }),
  };

  it("only issues a credential within the active tool invocation", async () => {
    const store = new InMemoryApprovalStore();
    const handler = new StorageBackedApprovalHandler(store).forMcpServer();
    const request = createApprovalRequest({
      moduleId: binding.resolvedModuleId,
      arguments: { x: 1 },
      context: Context.create(),
      moduleVersion: binding.moduleVersion,
      canonicalArgsDigest: binding.canonicalArgsDigest,
      binding,
    });
    expect(await handler.requestApproval(request)).toMatchObject({ status: "rejected" });
  });

  it("keeps operator IDs public and verifies then consumes the complete binding", async () => {
    const store = new InMemoryApprovalStore();
    const notifyCallback = vi.fn().mockResolvedValue(undefined);
    const provider = new StorageBackedApprovalHandler(store, { notifyCallback });
    const handler = provider.forMcpServer();
    const context = Context.create();
    const request = createApprovalRequest({
      moduleId: binding.resolvedModuleId,
      arguments: { x: 1 },
      context,
      moduleVersion: binding.moduleVersion,
      canonicalArgsDigest: binding.canonicalArgsDigest,
      binding,
    });
    const reply = { moduleId: binding.resolvedModuleId, confirmed: false, provider };
    const invoke = async <T,>(action: () => Promise<T>) => runApprovalInvocation(reply, context.data, action);
    try {
      const pending = await invoke(() => handler.requestApproval(request));
      expect(pending).toMatchObject({ status: "pending", auditId: expect.any(String), approvalId: expect.any(String) });
      const { auditId, approvalId } = pending;
      expect(auditId).not.toBe(approvalId);
      expect(notifyCallback).toHaveBeenCalledWith(auditId, binding.resolvedModuleId, { x: 1 });
      expect(await store.getResult(approvalId!)).toBeNull();
      expect(await handler.checkApprovalForPrincipal(auditId!, null)).toMatchObject({ status: "pending" });
      expect(await invoke(() => handler.verifyApproval(approvalId!, binding, 0))).toMatchObject({ valid: false });
      await store.resolve(auditId!, { approved: true });
      const stale = { ...binding, registrationGeneration: 2 };
      expect(await invoke(() => handler.verifyApproval(approvalId!, stale, 0))).toMatchObject({ valid: false });
      expect(await invoke(() => handler.verifyApproval(approvalId!, binding, 0))).toMatchObject({ valid: true });
      expect(await invoke(() => handler.verifyApproval(approvalId!, binding, 0))).toMatchObject({ valid: true });
      expect(await invoke(() => handler.consumeApproval(approvalId!, binding, 0))).toMatchObject({ consumed: true });
      expect(await invoke(() => handler.consumeApproval(approvalId!, binding, 0))).toMatchObject({ consumed: false });
    } finally {
      store.stop();
    }
  });
});

describe("ElicitationApprovalHandler approve truthiness", () => {
  const handler = new ElicitationApprovalHandler();

  it.each([
    ["empty array", []],
    ["empty object", {}],
    ["string false", "false"],
    ["string true", "true"],
    ["number 1", 1],
    ["null", null],
  ])("fails closed when accept carries %s as approve", async (_label, approve) => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept", content: { approve } });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });
    expect(result.status).toBe("rejected");
  });

  it("accepts when content omits approve (minimal client)", async () => {
    const elicitFn = vi.fn().mockResolvedValue({ action: "accept", content: {} });
    const result = await handler.requestApproval({
      moduleId: "test.module",
      arguments: {},
      context: { data: { [MCP_ELICIT_KEY]: elicitFn } },
    });
    expect(result.status).toBe("approved");
  });
});
