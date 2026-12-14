/**
 * AP-09 §3.2 retirement coverage: per-step gate configuration (`pipeline.configure`)
 * is retired; governed ACL and approval gates are always enforced.
 */

import { describe, expect, it } from "vitest";
import { DenyAllAuthorizer, Executor, InMemoryAuditSink, Registry } from "apcore-js";
import { Config } from "../../src/config/index.js";
import { createApp } from "../../src/app/index.js";

describe("Gate step configuration retirement (AP-09 §3.2)", () => {
  it.each([
    { acl_check: { ignore_errors: true } },
    { approval_gate: { ignore_errors: true } },
    { acl_check: { timeout_ms: 100 } },
    { approval_gate: { timeout_ms: 100 } },
  ])("rejects pipeline.configure %j with CONFIG_INVALID at createApp startup", async (configure) => {
    await expect(
      createApp({
        config: new Config({ pipeline: { strategy: "standard", configure } }),
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
      }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("always enforces ACL deny unconditionally in Governed Assembly Mode", async () => {
    const registry = new Registry();
    await registry.register("demo.secret", {
      description: "secret",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute: () => ({ ok: true }),
    });
    const executor = new Executor({
      registry,
      authorizer: new DenyAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    await expect(executor.call("demo.secret", {})).rejects.toMatchObject({ code: "ACL_DENIED" });
  });
});
