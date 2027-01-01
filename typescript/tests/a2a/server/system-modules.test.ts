import { AllowAllAuthorizer, InMemoryAuditSink } from "apcore-js";
/**
 * apcore's `system.*` management namespace — srs FR-AGC-003 (12, 13), FR-AGC-004
 * (11), FR-AGC-007. Resolves `apstack/apcore-a2a` issue #5.
 *
 * Two defects, deliberately fixed together. `sysModules: true` registered
 * nothing — the factory built the registration `Config` as
 * `{apcore: {sys_modules: ...}}` while apcore reads `sys_modules.enabled` in
 * legacy mode, so `registerSysModules` returned at its first line. And had that
 * config path been repaired on its own, the six read modules would have started
 * publishing the deployment's module inventory, health and usage to any
 * anonymous caller, because `/.well-known/` is auth-exempt and a deployment
 * without an `acl/` directory has no ACL at all.
 */
import { describe, it, expect, vi, afterEach } from "vitest";
import { ExecutionPolicy, Executor, Registry, module as apcoreModule } from "apcore-js";
import { Config } from "../../../src/config/index.js";
import { registerSysModules } from "../../../src/ops/index.js";
import { Type } from "@sinclair/typebox";
import { A2AServerFactory, createLocalA2AServer } from "../../../src/a2a/server/factory.js";

const baseOpts = {
  name: "agent",
  description: "d",
  version: "1.0.0",
  url: "http://localhost:8000",
};

function registryWithAUserModule(): Registry {
  const registry = new Registry();
  apcoreModule({
    id: "math.add",
    description: "Adds two numbers",
    inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
    outputSchema: Type.Object({ sum: Type.Number() }),
    execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
    registry,
  });
  return registry;
}

async function registerControlModules(registry: Registry, executor: Executor): Promise<void> {
  await registerSysModules(registry, {
    config: new Config({ sys_modules: { enabled: true, events: { enabled: true } } }),
  });
}

const systemIds = (registry: Registry): string[] =>
  registry
    .list()
    .filter((id: string) => id.startsWith("system."))
    .sort();

const create = async (registry: Registry, executor: unknown, opts: Record<string, unknown> = {}) =>
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  createLocalA2AServer(new A2AServerFactory(), registry as any, executor as any, { ...baseOpts, ...opts } as any);

afterEach(() => {
  vi.restoreAllMocks();
});

describe("apcore system.* modules", () => {
  it("actually registers them when sysModules is true", async () => {
    // The bug this pins: the flag was a silent no-op in every deployment.
    const registry = registryWithAUserModule();
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    await create(registry, executor, { sysModules: true });
    const ids = systemIds(registry);
    expect(ids.length).toBeGreaterThan(0);
    expect(ids).toContain("system.health.summary");
    expect(ids).toContain("system.manifest.full");
    expect(ids.some(id => id.startsWith("system.control."))).toBe(false);
    await executor.call("math.add", { a: 1, b: 2 });
    expect(await executor.call("system.health.module", { module_id: "math.add" })).toMatchObject({
      total_calls: 1, error_count: 0, status: "healthy",
    });
    const summary = await executor.call("system.health.summary", { include_healthy: false });
    expect(summary.summary).toMatchObject({ healthy: 2 });
    expect(summary.modules).not.toContainEqual(expect.objectContaining({ status: "healthy" }));
  });

  it("registers nothing when sysModules is false", async () => {
    const registry = registryWithAUserModule();
    await create(registry, new Executor({ registry }), { sysModules: false });
    expect(systemIds(registry)).toEqual([]);
  });

  it("keeps registered system modules off the public card", async () => {
    // srs FR-AGC-003 criteria 12 and 13, end to end and with no ACL configured —
    // which is the state of every deployment without an acl/ directory.
    const registry = registryWithAUserModule();
    const { agentCard } = await create(registry, new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() }), { sysModules: true });
    expect(systemIds(registry).length).toBeGreaterThan(0);
    expect((agentCard.skills ?? []).map((s) => s.id)).toEqual(["math.add"]);
  });

  it("denies approvals for controls even if the configured policy is non-strict", async () => {
    const registry = registryWithAUserModule();
    const executor = new Executor({
      registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(),
      policy: new ExecutionPolicy(null, { strict: false }),
    });
    await registerControlModules(registry, executor);
    expect(executor.governanceState().unprotectedControlSurface).toBe(false);

    const control = systemIds(registry).find(id => id.startsWith("system.control."));
    expect(control).toBeDefined();
    const descriptor = registry.getDefinition(control!);
    expect(descriptor?.annotations?.requiresApproval).toBe(true);
    const { agentCard } = await create(registry, executor);
    expect((agentCard.skills ?? []).map(skill => skill.id)).toEqual(["math.add"]);
  });

  it("stays quiet when the default approval policy protects the controls", async () => {
    const registry = registryWithAUserModule();
    const executor = new Executor({ registry });
    await registerControlModules(registry, executor);
    expect(executor.governanceState()).toMatchObject({
      controlModulesRegistered: true,
      unprotectedControlSurface: false,
    });

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await create(registry, executor);
    expect(warn.mock.calls.map((call) => String(call[0])).join("\n")).not.toContain("system.control");
  });

  it("stays quiet when only the read modules are registered", async () => {
    // srs FR-AGC-007 criterion 3.
    const registry = registryWithAUserModule();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await create(registry, new Executor({ registry }), { sysModules: true });
    expect(warn.mock.calls.map((c) => String(c[0])).join("\n")).not.toContain("system.control");
  });

  it("tolerates an executor that does not expose the accessor", async () => {
    // srs FR-AGC-007 criterion 5: the reaction is a diagnostic, not a dependency.
    const registry = registryWithAUserModule();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await expect(create(registry, { callAsync: async () => ({}) })).resolves.toBeDefined();
    expect(warn.mock.calls.map((c) => String(c[0])).join("\n")).not.toContain("system.control");
  });
});
