/**
 * Tests for src/system-cmd.ts (FE-11 system management commands).
 *
 * Covers the six per-subcommand registrars produced by the FE-13
 * system-cmd-split task, plus the backward-compat wrapper
 * `registerSystemCommands`.
 */

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { Command } from "commander";
import type { Executor } from "../../src/cli/cli.js";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/**
 * Minimal executor mock whose .call() returns a deterministic result
 * keyed by module id. validate() resolves (probe passes) by default.
 */
interface MockExecutorState {
  calls: Array<{ moduleId: string; input: Record<string, unknown> }>;
  responses: Record<string, unknown>;
  validateFails?: boolean;
}

function makeExecutor(initial: Partial<MockExecutorState> = {}): { executor: Executor; state: MockExecutorState } {
  const state: MockExecutorState = {
    calls: [],
    responses: initial.responses ?? {},
    validateFails: initial.validateFails ?? false,
  };
  const executor: Executor = {
    async execute(moduleId, input) {
      state.calls.push({ moduleId, input });
      if (moduleId in state.responses) return state.responses[moduleId];
      return {};
    },
    async call(moduleId, input) {
      state.calls.push({ moduleId, input });
      if (moduleId in state.responses) return state.responses[moduleId];
      return {};
    },
    async validate(_moduleId, _input) {
      if (state.validateFails) throw new Error("no system modules");
      return { valid: true, requiresApproval: false, checks: [] };
    },
  };
  return { executor, state };
}

// Silence stdout writes produced by command actions so vitest output stays clean.
let stdoutSpy: ReturnType<typeof vi.spyOn>;
let stderrSpy: ReturnType<typeof vi.spyOn>;
const origIsTTY = process.stdout.isTTY;

beforeEach(() => {
  stdoutSpy = vi.spyOn(process.stdout, "write").mockImplementation(() => true);
  stderrSpy = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
  // Force JSON path (non-TTY) for deterministic output capture.
  Object.defineProperty(process.stdout, "isTTY", { value: false, configurable: true });
});

afterEach(() => {
  stdoutSpy.mockRestore();
  stderrSpy.mockRestore();
  Object.defineProperty(process.stdout, "isTTY", { value: origIsTTY, configurable: true });
  vi.restoreAllMocks();
});

// ---------------------------------------------------------------------------
// Smoke (import)
// ---------------------------------------------------------------------------

describe("system-cmd module (smoke)", () => {
  it("is importable", async () => {
    const sys = await import("../../src/cli/system-cmd.js");
    expect(sys).toBeDefined();
  });
});

// ---------------------------------------------------------------------------
// Per-subcommand registrar attachment
// ---------------------------------------------------------------------------

describe("per-subcommand registrars attach to apcliGroup", () => {
  it("registerHealthCommand attaches 'health' subcommand", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerHealthCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("health");
  });

  it("registerUsageCommand attaches 'usage' subcommand", async () => {
    const { registerUsageCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerUsageCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("usage");
  });

  it("registerEnableCommand attaches 'enable' subcommand", async () => {
    const { registerEnableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerEnableCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("enable");
  });

  it("registerDisableCommand attaches 'disable' subcommand", async () => {
    const { registerDisableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerDisableCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("disable");
  });

  it("registerReloadCommand attaches 'reload' subcommand", async () => {
    const { registerReloadCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerReloadCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("reload");
  });

  it("registerConfigCommand attaches 'config' subcommand (with get/set children)", async () => {
    const { registerConfigCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const apcliGroup = new Command("apcli");
    registerConfigCommand(apcliGroup, executor);
    expect(apcliGroup.commands.map((c) => c.name())).toContain("config");
    const configCmd = apcliGroup.commands.find((c) => c.name() === "config")!;
    const childNames = configCmd.commands.map((c) => c.name());
    expect(childNames).toContain("get");
    expect(childNames).toContain("set");
  });
});

// ---------------------------------------------------------------------------
// Behavioral parity: invoke action and verify downstream call.
// ---------------------------------------------------------------------------

describe("per-subcommand behavioral parity", () => {
  it("health (no module arg) calls system.health.summary with threshold + all", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: {
        "system.health.summary": { summary: { total_modules: 0 }, modules: [] },
      },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerHealthCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(["health", "--format", "json"], { from: "user" });
    const summaryCall = state.calls.find((c) => c.moduleId === "system.health.summary");
    expect(summaryCall).toBeDefined();
    expect(summaryCall!.input).toMatchObject({
      error_rate_threshold: 0.01,
      include_healthy: false,
    });
  });

  it("health <module-id> calls system.health.module", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.health.module": { module_id: "foo", status: "healthy" } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerHealthCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(["health", "foo", "--format", "json"], { from: "user" });
    const moduleCall = state.calls.find((c) => c.moduleId === "system.health.module");
    expect(moduleCall).toBeDefined();
    expect(moduleCall!.input).toEqual({ module_id: "foo" });
  });

  it("limits recent errors locally without changing the module response", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const response = { recent_errors: [{ code: "ONE" }, { code: "TWO" }] };
    const { executor } = makeExecutor({ responses: { "system.health.module": response } });
    const group = new Command("apcli");
    registerHealthCommand(group, executor);
    await group.parseAsync(["health", "foo", "--errors", "1", "--format", "json"], { from: "user" });
    expect(JSON.parse(stdoutSpy.mock.calls.flat().join("")).recent_errors).toEqual([{ code: "ONE" }]);
    expect(response.recent_errors).toHaveLength(2);
  });

  it("runs health detail through the governed Ops executor", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { createApp } = await import("apcore-kit/app");
    const { AllowAllAuthorizer, InMemoryAuditSink } = await import("apcore-js");
    const app = await createApp({
      authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(),
      registerSysModules: true, enableMetrics: true,
    });
    try {
      const target = "system.health.summary";
      const metrics = app.metricsCollector;
      if (!metrics) throw new Error("Expected metrics to be enabled");
      metrics.recordCall(target, { status: "error" });
      metrics.recordError(target, "ONE");
      metrics.recordError(target, "TWO");
      const group = new Command("apcli");
      registerHealthCommand(group, app.executor);
      await group.parseAsync(["health", target, "--format", "json"], { from: "user" });
      expect(JSON.parse(stdoutSpy.mock.calls.flat().join(""))).toMatchObject({
        module_id: target, status: "error", total_calls: 1, error_count: 1, error_rate: 1,
      });
      await expect(app.executor.call(target, {})).resolves.toMatchObject({ summary: { error: 1 } });
    } finally {
      await app.close();
    }
  });

  it("usage (no module arg) calls system.usage.summary with period", async () => {
    const { registerUsageCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.usage.summary": { period: "24h", modules: [] } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerUsageCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(["usage", "--format", "json"], { from: "user" });
    const call = state.calls.find((c) => c.moduleId === "system.usage.summary");
    expect(call).toBeDefined();
    expect(call!.input).toMatchObject({ period: "24h" });
  });

  it("enable calls system.control.toggle_feature with enabled:true", async () => {
    const { registerEnableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.control.toggle_feature": { ok: true } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerEnableCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(
      ["enable", "mymod", "--reason", "testing", "--yes", "--format", "json"],
      { from: "user" },
    );
    const call = state.calls.find((c) => c.moduleId === "system.control.toggle_feature");
    expect(call).toBeDefined();
    expect(call!.input).toMatchObject({
      module_id: "mymod",
      enabled: true,
      reason: "testing",
    });
  });

  it("disable calls system.control.toggle_feature with enabled:false", async () => {
    const { registerDisableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.control.toggle_feature": { ok: true } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerDisableCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(
      ["disable", "mymod", "--reason", "broken", "--yes", "--format", "json"],
      { from: "user" },
    );
    const call = state.calls.find((c) => c.moduleId === "system.control.toggle_feature");
    expect(call).toBeDefined();
    expect(call!.input).toMatchObject({
      module_id: "mymod",
      enabled: false,
      reason: "broken",
    });
  });

  it("reload calls system.control.reload_module", async () => {
    const { registerReloadCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: {
        "system.control.reload_module": {
          previous_version: "1.0.0",
          new_version: "1.0.1",
          reload_duration_ms: 42,
        },
      },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerReloadCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(
      ["reload", "mymod", "--reason", "bugfix", "--yes", "--format", "json"],
      { from: "user" },
    );
    const call = state.calls.find((c) => c.moduleId === "system.control.reload_module");
    expect(call).toBeDefined();
    expect(call!.input).toMatchObject({ module_id: "mymod", reason: "bugfix" });
  });

  it("config get reads Config directly, NOT via executor (D10-005)", async () => {
    // Spec (usability-enhancements.md): `config get` calls Config.get(key)
    // directly (read-only, no approval, no executor round-trip), matching
    // apcore-cli-python `Config().get(key)`. It must NOT route through
    // executor.call("system.config.get").
    const { registerConfigCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.config.get": { value: 42 } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerConfigCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(["config", "get", "foo.bar", "--format", "json"], { from: "user" });
    // The executor must NOT be consulted for a read.
    const call = state.calls.find((c) => c.moduleId === "system.config.get");
    expect(call).toBeUndefined();
    // Output is still emitted for the requested key.
    expect(stdoutSpy).toHaveBeenCalled();
  });

  it("config set calls system.control.update_config with parsed value", async () => {
    const { registerConfigCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: {
        "system.control.update_config": { old_value: 1, new_value: 99 },
      },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerConfigCommand(apcliGroup, executor);
    // Audit D11-B-001 (2026-05-08): client-side approval gate now wired
    // for `config set` (cross-SDK parity with Python+Rust). Pass --yes to
    // bypass the prompt; without it a non-TTY invocation throws
    // ApprovalDeniedError and exits 46.
    await apcliGroup.parseAsync(
      ["config", "set", "foo.bar", "99", "--reason", "tuning", "--yes", "--format", "json"],
      { from: "user" },
    );
    const call = state.calls.find((c) => c.moduleId === "system.control.update_config");
    expect(call).toBeDefined();
    expect(call!.input).toMatchObject({ key: "foo.bar", value: 99, reason: "tuning" });
  });
});

// ---------------------------------------------------------------------------
// Probe helper: called once per invocation (no duplicate probe work).
// ---------------------------------------------------------------------------

describe("loadProbe caching", () => {
  it("each registrar does NOT re-run the probe on every call", async () => {
    // The split is specified so that `registerXxxCommand` is a pure
    // attach-only operation (no probe). The probe gating happens only
    // inside the backward-compat `registerSystemCommands` wrapper.
    // Therefore: constructing six subcommands from six registrars
    // MUST NOT call executor.validate at all.
    const { registerHealthCommand, registerUsageCommand, registerEnableCommand,
            registerDisableCommand, registerReloadCommand, registerConfigCommand } =
      await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor();
    const validateSpy = vi.spyOn(executor, "validate" as never);
    const apcliGroup = new Command("apcli");
    registerHealthCommand(apcliGroup, executor);
    registerUsageCommand(apcliGroup, executor);
    registerEnableCommand(apcliGroup, executor);
    registerDisableCommand(apcliGroup, executor);
    registerReloadCommand(apcliGroup, executor);
    registerConfigCommand(apcliGroup, executor);
    expect(validateSpy).not.toHaveBeenCalled();
  });
});

// Backward-compat wrapper registerSystemCommands removed in FE-13
// create-cli-integration. Individual registrar tests above cover attachment
// + behavior parity; the central dispatcher is exercised in tests/main.test.ts.

// ---------------------------------------------------------------------------
// Exit-code fidelity (review fix #3): emitErrorAndExit maps err.code via
// exitCodeForError so scripted callers can distinguish ACL_DENIED (77) from
// MODULE_NOT_FOUND (44) from generic MODULE_EXECUTE_ERROR (1).
// ---------------------------------------------------------------------------

describe("emitErrorAndExit: exit-code fidelity via exitCodeForError", () => {
  it("maps apcore err.code 'ACL_DENIED' to exit(77), not exit(1)", async () => {
    const { registerEnableCommand } = await import("../../src/cli/system-cmd.js");
    const aclError = Object.assign(new Error("access denied"), { code: "ACL_DENIED" });
    const executor: Executor = {
      async execute() { throw aclError; },
      async call() { throw aclError; },
    };
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerEnableCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(
        ["enable", "mymod", "--reason", "test", "--yes", "--format", "json"],
        { from: "user" },
      ),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(77);
    exitSpy.mockRestore();
  });

  it("maps apcore err.code 'MODULE_NOT_FOUND' to exit(44)", async () => {
    const { registerDisableCommand } = await import("../../src/cli/system-cmd.js");
    const nfError = Object.assign(new Error("not found"), { code: "MODULE_NOT_FOUND" });
    const executor: Executor = {
      async execute() { throw nfError; },
      async call() { throw nfError; },
    };
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerDisableCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(
        ["disable", "mymod", "--reason", "test", "--yes", "--format", "json"],
        { from: "user" },
      ),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(44);
    exitSpy.mockRestore();
  });

  it("falls back to exit(1) when error carries no recognized code", async () => {
    const { registerReloadCommand } = await import("../../src/cli/system-cmd.js");
    const executor: Executor = {
      async execute() { throw new Error("generic failure"); },
      async call() { throw new Error("generic failure"); },
    };
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerReloadCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(
        ["reload", "mymod", "--reason", "test", "--yes", "--format", "json"],
        { from: "user" },
      ),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(1);
    exitSpy.mockRestore();
  });
});

// ---------------------------------------------------------------------------
// Audit D11-B-001 (2026-05-08): client-side approval gate parity with
// Python `_check_system_approval` and Rust `require_approval_for_system_command`.
// Each mutating subcommand must invoke `checkApproval` before calling the
// executor; without `--yes` AND with non-TTY stdin, the subcommand exits 46
// (APPROVAL_DENIED). The `--yes` flag bypasses the gate.
// ---------------------------------------------------------------------------

describe("client-side approval gate (D11-B-001)", () => {
  const origStdinTTY = process.stdin.isTTY;
  beforeEach(() => {
    Object.defineProperty(process.stdin, "isTTY", { value: false, configurable: true });
  });
  afterEach(() => {
    Object.defineProperty(process.stdin, "isTTY", { value: origStdinTTY, configurable: true });
  });

  it("enable without --yes on non-TTY exits 46 and never calls executor", async () => {
    const { registerEnableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({});
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerEnableCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(["enable", "mymod", "--reason", "test"], { from: "user" }),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(46);
    expect(state.calls).toHaveLength(0);
    exitSpy.mockRestore();
  });

  it("disable without --yes on non-TTY exits 46", async () => {
    const { registerDisableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor({});
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerDisableCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(["disable", "mymod", "--reason", "test"], { from: "user" }),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(46);
    exitSpy.mockRestore();
  });

  it("reload without --yes on non-TTY exits 46", async () => {
    const { registerReloadCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor({});
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerReloadCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(["reload", "mymod", "--reason", "test"], { from: "user" }),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(46);
    exitSpy.mockRestore();
  });

  it("config set without --yes on non-TTY exits 46", async () => {
    const { registerConfigCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor({});
    const exitSpy = vi.spyOn(process, "exit").mockImplementation(((_code?: number) => {
      throw new Error("__EXIT__");
    }) as never);
    const apcliGroup = new Command("apcli").exitOverride();
    registerConfigCommand(apcliGroup, executor);
    await expect(
      apcliGroup.parseAsync(
        ["config", "set", "k", "v", "--reason", "tuning"],
        { from: "user" },
      ),
    ).rejects.toThrow("__EXIT__");
    expect(exitSpy).toHaveBeenCalledWith(46);
    exitSpy.mockRestore();
  });

  it("enable with --yes bypasses the gate even on non-TTY", async () => {
    const { registerEnableCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor({
      responses: { "system.control.toggle_feature": { ok: true } },
    });
    const apcliGroup = new Command("apcli").exitOverride();
    registerEnableCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(
      ["enable", "mymod", "--reason", "test", "--yes", "--format", "json"],
      { from: "user" },
    );
    expect(state.calls.find((c) => c.moduleId === "system.control.toggle_feature")).toBeDefined();
  });
});

// ---------------------------------------------------------------------------
// Health summary tier coverage
// ---------------------------------------------------------------------------

describe("health summary covers all four tiers", () => {
  /**
   * apcore classifies modules as healthy / degraded / error / **unknown**, and
   * `unknown` ("no calls recorded yet") is the state every module in a fresh
   * project is in. Iterating only the first three made the summary line
   * contradict the table printed directly above it — the rows listed modules
   * while the total read "no data". apcore >= 0.28.0 declares the four-tier
   * set canonically in `sys-health-summary.schema.json`; the SDKs emitted
   * `unknown` all along.
   */
  async function renderHealth(summary: Record<string, number>, filtered = false): Promise<string> {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { executor } = makeExecutor({
      responses: {
        "system.health.summary": {
          summary,
          modules: filtered ? [] : [
            { module_id: "probe.echo", status: "unknown", error_rate: 0, top_error: null },
          ],
        },
      },
    });
    // The TTY branch is the one that renders the tally; the non-TTY default
    // set in beforeEach routes to JSON instead.
    Object.defineProperty(process.stdout, "isTTY", { value: true, configurable: true });

    const apcliGroup = new Command("apcli");
    registerHealthCommand(apcliGroup, executor);
    await apcliGroup.parseAsync(filtered ? ["health"] : ["health", "--all"], { from: "user" });

    return stdoutSpy.mock.calls.map((c) => String(c[0])).join("");
  }

  it("keeps the tally when all visible rows are filtered out", async () => {
    expect(await renderHealth({ total_modules: 2, healthy: 2 }, true)).toContain("2 healthy");
  });

  it("reports an unknown-only project instead of 'no data'", async () => {
    const out = await renderHealth({
      total_modules: 1,
      healthy: 0,
      degraded: 0,
      error: 0,
      unknown: 1,
    });

    expect(out).toContain("Summary: 1 unknown");
    expect(out).not.toContain("no data");
  });

  it("reports all four tiers", async () => {
    const out = await renderHealth({
      total_modules: 10,
      healthy: 4,
      degraded: 3,
      error: 2,
      unknown: 1,
    });

    expect(out).toContain("4 healthy");
    expect(out).toContain("3 degraded");
    expect(out).toContain("2 error");
    expect(out).toContain("1 unknown");
  });

  it("still says 'no data' when the tally is genuinely empty", async () => {
    const out = await renderHealth({
      total_modules: 0,
      healthy: 0,
      degraded: 0,
      error: 0,
      unknown: 0,
    });

    expect(out).toContain("no data");
  });
});

describe("health migration", () => {
  it.each(["0", "1", "1e-2"])("forwards threshold %s and preserves legacy JSON", async rate => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const response = { total_modules: 1, disabled: 1, modules: [] };
    const { executor, state } = makeExecutor({ responses: { "system.health.summary": response } });
    const group = new Command();
    registerHealthCommand(group, executor);
    await group.parseAsync(["health", "--threshold", rate, "--all", "--format", "json"], { from: "user" });
    expect(state.calls[0].input).toEqual({ error_rate_threshold: Number(rate), include_healthy: true });
    expect(JSON.parse(stdoutSpy.mock.calls.flat().join(""))).toEqual(response);
  });

  it.each(["0.1oops", "NaN", "inf", "1.1", "-0.1", "0_1"])("rejects %s before dispatch", async rate => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const { executor, state } = makeExecutor();
    const group = new Command();
    registerHealthCommand(group, executor);
    group.commands[0].exitOverride();
    await expect(group.parseAsync(["health", "--threshold", rate], { from: "user" })).rejects.toMatchObject({
      code: "commander.invalidArgument",
    });
    expect(state.calls).toHaveLength(0);
  });

  it("reads legacy tallies, honors zero errors and does not invent p99", async () => {
    const { registerHealthCommand } = await import("../../src/cli/system-cmd.js");
    const detail: Record<string, unknown> = { module_id: "test.echo", total_calls: 4, error_calls: 2 };
    const { executor } = makeExecutor({ responses: {
      "system.health.summary": { total_modules: 4, healthy: 3, disabled: 1, modules: [] },
      "system.health.module": detail,
    } });
    Object.defineProperty(process.stdout, "isTTY", { value: true, configurable: true });
    const render = async (args: string[]) => {
      stdoutSpy.mockClear();
      const group = new Command();
      registerHealthCommand(group, executor);
      await group.parseAsync(["health", ...args], { from: "user" });
      return stdoutSpy.mock.calls.map(([text]) => text).join("");
    };
    expect(await render([])).toContain("3 healthy, 1 disabled");
    const text = await render(["test.echo"]);
    expect(text).toContain("2 errors");
    expect(text).not.toContain("ms p99");
    detail.error_count = 0;
    expect(await render(["test.echo"])).toContain("0 errors");
  });
});
