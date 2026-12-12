import { describe, it, expect } from "vitest";
import { createApprovalResult, Executor, InMemoryAuditSink, Registry, type GovernedApprovalHandler } from "apcore-js";
import { ACL, ACLAuthorizer } from "apcore-kit/config";
import { GovernedCliApprovalHandler, withCliApproval } from "../../src/cli/approval.js";

/** An ACL-scoped requirement is effective even without a module annotation. */
async function appWithArgumentScopedRule(approvalHandler: GovernedApprovalHandler = new GovernedCliApprovalHandler()) {
  const registry = new Registry();
  await registry.register("git.push", {
    description: "Push the test branch",
    annotations: { requiresApproval: false },
    inputSchema: {
      type: "object",
      properties: { remote: { type: "string" }, force: { type: "boolean" } },
    },
    outputSchema: {
      type: "object",
      properties: { pushed: { type: "boolean" }, force: { type: "boolean" } },
    },
    execute: async (input: Record<string, unknown>) => ({
      pushed: true,
      force: input.force === true,
    }),
  });

  const acl = new ACL(
    [
      {
        callers: ["*"],
        targets: ["git.push"],
        effect: "allow",
        approval: "required",
        conditions: { arguments: { has_key: ["force"] } },
      },
      { callers: ["*"], targets: ["*"], effect: "allow" },
    ],
    "deny",
  );
  return new Executor({
    registry,
    governed: true,
    authorizer: new ACLAuthorizer(acl),
    auditSink: new InMemoryAuditSink(),
    governedApprovalHandler: approvalHandler,
  });
}

describe("ACL argument-scoped approval reaches GovernedCliApprovalHandler", () => {
  it("runs an ungated call without consulting the handler", async () => {
    const executor = await appWithArgumentScopedRule();

    await expect(
      executor.call("git.push", { remote: "origin" }),
    ).resolves.toEqual({ pushed: true, force: false });
  });

  it("routes an ACL-gated call through the handler and runs it", async () => {
    const executor = await appWithArgumentScopedRule();

    await expect(
      withCliApproval("git.push", true, undefined, () => executor.call("git.push", { remote: "origin", force: true })),
    ).resolves.toEqual({ pushed: true, force: true });
  });

  it("reports the governance-effective requirement from validate()", async () => {
    // §7.9.5: the union is what `apcli validate` and `--dry-run` forward.
    const executor = await appWithArgumentScopedRule();

    const plain = await executor.validate("git.push", { remote: "origin" });
    const forced = await executor.validate("git.push", {
      remote: "origin",
      force: true,
    });

    expect(plain.requiresApproval).toBe(false);
    expect(forced.requiresApproval).toBe(true);
  });

  it("consults a refusing handler only for the ACL-matched call", async () => {
    const seen: string[] = [];
    class RefusingHandler extends GovernedCliApprovalHandler {
      override async requestApproval(request: { moduleId: string; arguments: Record<string, unknown> }) {
        seen.push(`${request.moduleId}(${Object.keys(request.arguments).sort().join(",")})`);
        return createApprovalResult({ status: "rejected", reason: "refused by the test handler" });
      }
    }
    const executor = await appWithArgumentScopedRule(new RefusingHandler());

    await expect(
      executor.call("git.push", { remote: "origin" }),
    ).resolves.toEqual({ pushed: true, force: false });
    expect(seen).toEqual([]);

    await expect(
      executor.call("git.push", { remote: "origin", force: true }),
    ).rejects.toMatchObject({ code: "APPROVAL_DENIED" });
    expect(seen).toEqual(["git.push(force,remote)"]);
  });
});
