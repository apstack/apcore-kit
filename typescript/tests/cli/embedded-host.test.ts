import { APCore } from "apcore-js";
import { describe, expect, it, vi } from "vitest";
import { createCli, runCli } from "../../src/cli/embedded.js";

async function fixture() {
  const app = new APCore();
  const execute = vi.fn((args: Record<string, unknown>) => args);
  await app.register("example.assets.build", {
    description: "Build a manifest",
    execute,
    outputSchema: { type: "object" },
    inputSchema: {
      type: "object",
      properties: {
        file: { type: "string" },
        useCache: { type: "boolean" },
        count: { type: "integer", default: 5 },
        format: { type: "string" },
      },
      required: ["file"],
    },
  });
  const host = {
    registry: app.registry,
    executor: app.executor,
    progName: "demo",
    version: "1.0",
    builtins: false,
    commands: {
      "example.assets.build": {
        path: ["assets", "build"],
        aliases: ["assets:build"],
        positional: ["file"],
        flags: { format: "file-format", useCache: "cache" },
        examples: ["demo assets build file.json"],
      },
    },
  };
  return { app, host, execute };
}

describe("embedded host", () => {
  it("projects paths and aliases onto one governed handler", async () => {
    const { host, execute } = await fixture();
    const out = vi.fn();
    const r = await runCli({ ...host, stdout: { write: out } }, [
      "assets",
      "build",
      "a",
      "--file-format",
      "svg",
      "--json",
    ]);
    expect(r).toMatchObject({ exitCode: 0, ok: true, result: { file: "a", count: 5, format: "svg" } });
    expect(execute.mock.calls[0][0]).toEqual({ file: "a", count: 5, format: "svg" });
    expect(out).toHaveBeenCalledTimes(1);
    expect(JSON.parse(out.mock.calls[0][0])).toEqual(r.result);
    await runCli(host, ["assets:build", "b", "--no-cache", "--count", "-3"]);
    expect(execute.mock.calls[1][0]).toEqual({ file: "b", useCache: false, count: -3 });
    expect(execute).toHaveBeenCalledTimes(2);
    expect(createCli(host).commands.map((c) => c.name())).not.toContain("apcli");
  });
  it("keeps stdin above defaults and below explicit flags", async () => {
    const { host } = await fixture();
    const r = await runCli({ ...host, stdin: '{"file":"f","count":9,"useCache":true}' }, [
      "assets:build",
      "--input",
      "-",
    ]);
    expect(r.result).toEqual({ file: "f", count: 9, useCache: true });
  });
  it("detects ambiguous paths and reserved flags without exiting", async () => {
    const { host, app } = await fixture();
    const exit = vi.spyOn(process, "exit").mockImplementation(() => {
      throw new Error("process.exit");
    });
    try {
      expect(() => createCli({ ...host, commands: {} })).toThrow(/format/);
      await app.register("example.other", {
        description: "Test",
        inputSchema: { type: "object" },
        outputSchema: { type: "object" },
        execute: () => ({}),
      });
      for (const path of [["assets"], ["assets:build"], ["assets", "build"], ["assets", "build", "more"]]) {
        expect(() => createCli({ ...host, commands: { ...host.commands, "example.other": { path } } })).toThrow(
          /conflict/i,
        );
      }
      expect(exit).not.toHaveBeenCalled();
    } finally {
      exit.mockRestore();
    }
  });
  it("offers machine-readable help, discovery and version without dispatch", async () => {
    const { host, execute } = await fixture();
    expect((await runCli(host, ["--help", "--json"])).result).toMatchObject({
      name: "demo",
      commands: [{ path: ["assets", "build"] }],
    });
    expect((await runCli(host, ["assets:build", "--help", "--json"])).result).toMatchObject({
      moduleId: "example.assets.build",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      examples: ["demo assets build file.json"],
    });
    expect((await runCli(host, ["--version", "--json"])).result).toEqual({ version: "1.0" });
    expect(execute).not.toHaveBeenCalled();
  });
  it("keeps failures parseable and host-controlled", async () => {
    const { host, execute } = await fixture();
    for (const args of [
      ["unknown"],
      ["assets:build", "--bogus"],
      ["assets:build", "f", "--count", "10x"],
      ["assets:build"],
    ]) {
      const write = vi.fn();
      const r = await runCli({ ...host, exitCodes: { SCHEMA_VALIDATION_ERROR: 9 }, stdout: { write } }, [
        ...args,
        "--json",
      ]);
      expect(r.ok).toBe(false);
      expect(r.exitCode).toBe(args.length === 1 && args[0] === "assets:build" ? 9 : 2);
      expect(write).toHaveBeenCalledTimes(1);
      expect(JSON.parse(write.mock.calls[0][0])).toMatchObject({ error: true, exit_code: r.exitCode });
    }
    expect(execute).not.toHaveBeenCalled();
  });
});

describe("embedded JSON boundary", () => {
  const registry = {
    list: () => ["local.echo"],
    getDefinition: () => ({
      moduleId: "local.echo",
      name: null,
      description: "Echo",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
    }),
  };
  it.each([1n, Infinity, [undefined], Symbol("bad")].map((value) => ({ value })))(
    "reports non-JSON output (%s) once",
    async ({ value }) => {
      const write = vi.fn();
      const call = vi.fn(async () => ({ value }));
      const result = await runCli({ registry, executor: { call }, stdout: { write } }, [
        "local",
        "echo",
        "--json",
      ]);
      expect(result.ok).toBe(false);
      expect(JSON.parse(write.mock.calls[0][0])).toMatchObject({ error: true, code: "CLI_OUTPUT_INVALID" });
      expect(call).toHaveBeenCalledTimes(1);
      expect(write).toHaveBeenCalledTimes(1);
    },
  );
  it("omits optional undefined fields but rejects a missing result", async () => {
    const invoke = (result: unknown) =>
      runCli({ registry, executor: { call: async () => result } }, ["local", "echo"]);
    expect(await invoke({ nodes: [{ text: undefined }] })).toMatchObject({ ok: true });
    expect(await invoke(undefined)).toMatchObject({ ok: false, result: { code: "CLI_OUTPUT_INVALID" } });
  });
  it("isolates concurrent identities, injected inputs and writers", async () => {
    const { host, app } = await fixture();
    await app.register("example.who", {
      description: "Identity",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute: async (_, ctx) => ({ id: ctx.identity?.id }),
    });
    const results = await Promise.all(
      ["first", "second"].map(async (id) => {
        const write = vi.fn();
        const r = await runCli(
          {
            ...host,
            stdout: { write },
            stripPrefix: "example",
            extraInput: async () => {
              await Promise.resolve();
              return {};
            },
          },
          ["--identity-id", id, "who"],
        );
        expect(write).toHaveBeenCalledTimes(1);
        expect(JSON.parse(write.mock.calls[0][0])).toEqual({ id });
        return r.result;
      }),
    );
    expect(results).toEqual([{ id: "first" }, { id: "second" }]);
  });
  it("keeps application errors unwrapped and supports native exit codes", async () => {
    const result = { ok: false, exitCode: 7, code: "APP_CONFLICT" };
    const response = await runCli(
      { registry, executor: { call: async () => result }, adapt: (r) => ({ ...r, ok: false, exitCode: 7 }) },
      ["local", "echo"],
    );
    expect(response).toMatchObject({ ok: false, exitCode: 7, result });
  });
  it("preserves host-adapted failure status when --fields omits status keys", async () => {
    const payload = {
      ok: false,
      exitCode: 1,
      data: null,
      diagnostics: [{ message: "Resource missing" }],
    };
    const call = vi.fn(async () => payload);
    const adapt = vi.fn((outcome: { ok: boolean; exitCode: number; moduleId?: string; result: unknown }) => {
      const value = outcome.result;
      if (outcome.ok && value && typeof value === "object" && "ok" in value && (value as { ok?: unknown }).ok === false) {
        const exitCode = "exitCode" in value && typeof (value as { exitCode?: unknown }).exitCode === "number"
          ? (value as { exitCode: number }).exitCode
          : 1;
        return { ...outcome, ok: false, exitCode };
      }
      return outcome;
    });
    const cases: Array<{ args: string[]; expectedResult: unknown; envelope?: boolean }> = [
      { args: ["local", "echo"], expectedResult: payload },
      { args: ["local", "echo", "--fields", "ok,exitCode"], expectedResult: { ok: false, exitCode: 1 } },
      { args: ["local", "echo", "--fields", "data"], expectedResult: { data: null } },
      { args: ["local", "echo", "--fields", "diagnostics"], expectedResult: { diagnostics: [{ message: "Resource missing" }] } },
      { args: ["local", "echo", "--fields", "data"], expectedResult: { data: null }, envelope: true },
    ];
    for (const { args, expectedResult, envelope } of cases) {
      call.mockClear();
      adapt.mockClear();
      const write = vi.fn();
      const response = await runCli(
        { registry, executor: { call }, adaptStatus: adapt, envelope, stdout: { write } },
        args,
      );
      expect(response.ok).toBe(false);
      expect(response.exitCode).toBe(1);
      expect(response.result).toEqual(expectedResult);
      expect(call).toHaveBeenCalledTimes(1);
      expect(adapt).toHaveBeenCalledTimes(1);
      expect(write).toHaveBeenCalledTimes(1);
      expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? response : expectedResult);
    }
  });
  it("handles --fields across missing fields, empty objects, non-objects, custom exit codes and serialization faults", async () => {
    const adaptStatus = (outcome: { ok: boolean; exitCode: number; moduleId?: string; result: unknown }) => {
      const value = outcome.result;
      if (outcome.ok && value && typeof value === "object" && "ok" in value && (value as { ok?: unknown }).ok === false) {
        return { ...outcome, ok: false, exitCode: 7 };
      }
      return outcome;
    };

    // Missing nested field on business failure still preserves exitCode 7
    const missing = await runCli(
      { registry, executor: { call: async () => ({ ok: false, data: {} }) }, adaptStatus },
      ["local", "echo", "--fields", "data.missing,nonexistent"],
    );
    expect(missing).toMatchObject({ ok: false, exitCode: 7, result: { "data.missing": null, nonexistent: null } });

    // Empty object result with --fields
    const empty = await runCli(
      { registry, executor: { call: async () => ({}) } },
      ["local", "echo", "--fields", "a"],
    );
    expect(empty).toMatchObject({ ok: true, exitCode: 0, result: { a: null } });

    // Null result passes through untouched even with --fields
    const nullResult = await runCli(
      { registry, executor: { call: async () => null } },
      ["local", "echo", "--fields", "a"],
    );
    expect(nullResult).toMatchObject({ ok: true, exitCode: 0, result: null });

    // Circular reference fails cleanly with CLI_OUTPUT_INVALID; selecting an acyclic field succeeds while preserving status
    const cyclic: Record<string, unknown> = { ok: false, safe: "ok" };
    cyclic.self = cyclic;
    const cyclicFull = await runCli(
      { registry, executor: { call: async () => cyclic }, adaptStatus, exitCodes: { CLI_OUTPUT_INVALID: 3 } },
      ["local", "echo"],
    );
    expect(cyclicFull).toMatchObject({ ok: false, exitCode: 3, result: { error: true, code: "CLI_OUTPUT_INVALID", exit_code: 3 } });

    const cyclicSelected = await runCli(
      { registry, executor: { call: async () => cyclic }, adaptStatus },
      ["local", "echo", "--fields", "safe"],
    );
    expect(cyclicSelected).toMatchObject({ ok: false, exitCode: 7, result: { safe: "ok" } });

    // Prototype keys in --fields produce explicit null instead of leaking functions or failing serialization
    const proto = await runCli(
      { registry, executor: { call: async () => ({ ok: false, data: 1 }) }, adaptStatus },
      ["local", "echo", "--fields", "constructor,toString,data"],
    );
    expect(proto).toMatchObject({ ok: false, exitCode: 7, result: { constructor: null, toString: null, data: 1 } });

    // Throwing or invalid adapt falls back to CLI_OUTPUT_INVALID
    const badAdapt = await runCli(
      { registry, executor: { call: async () => ({ ok: true }) }, adapt: () => { throw new Error("boom"); } },
      ["local", "echo"],
    );
    expect(badAdapt).toMatchObject({ ok: false, exitCode: 1, result: { error: true, code: "CLI_OUTPUT_INVALID" } });

    // Protocol error does not get stripped by --fields
    const protoErr = await runCli(
      { registry, executor: { call: async () => { throw Object.assign(new Error("denied"), { code: "ACL_DENIED" }); } } },
      ["local", "echo", "--fields", "data"],
    );
    expect(protoErr).toMatchObject({ ok: false, exitCode: 77, result: { error: true, code: "ACL_DENIED" } });

    // emitErrorJson survives non-serializable details / ai_guidance without crashing
    const { emitErrorJson } = await import("../../src/cli/error-output.js");
    const errChunks: string[] = [];
    const badErr = Object.assign(new Error("boom"), { code: "MODULE_EXECUTE_ERROR", details: { n: 1n }, ai_guidance: { n: 2n } });
    emitErrorJson(badErr, 1, { write: (s) => errChunks.push(s) });
    expect(JSON.parse(errChunks.join(""))).toEqual({
      error: true,
      code: "MODULE_EXECUTE_ERROR",
      message: "boom",
      exit_code: 1,
    });
  });
  it("propagates stdout writer failures as host I/O errors without re-invoking the handler", async () => {
    const call = vi.fn(async () => ({ ok: true }));
    await expect(
      runCli({ registry, executor: { call }, stdout: { write() { throw new Error("EPIPE"); } } }, ["local", "echo"]),
    ).rejects.toThrow("EPIPE");
    expect(call).toHaveBeenCalledTimes(1);

    await expect(
      runCli({ registry, executor: { call }, stdout: { write: async () => { throw new Error("ASYNC_IO"); } } }, ["local", "echo"]),
    ).rejects.toThrow("ASYNC_IO");
    expect(call).toHaveBeenCalledTimes(2);
  });
  it("keeps business failure audit outcomes distinct from protocol errors and preserves audit recovery", async () => {
    const { AllowAllAuthorizer, Executor, InMemoryAuditSink, Registry } = await import("apcore-js");
    const reg = new Registry();
    await reg.register("biz.check", {
      description: "Check project",
      inputSchema: { type: "object", properties: { failProtocol: { type: "boolean" } } },
      outputSchema: { type: "object" },
      execute: ({ failProtocol }) => {
        if (failProtocol) throw Object.assign(new Error("boom"), { code: "MODULE_EXECUTE_ERROR" });
        return { ok: false, exitCode: 1, data: null, diagnostics: [{ message: "Resource missing" }] };
      },
    });
    const sink = new InMemoryAuditSink();
    const executor = new Executor({ registry: reg, authorizer: new AllowAllAuthorizer(), auditSink: sink });
    const adapt = (o: { ok: boolean; exitCode: number; moduleId?: string; result: unknown }) => {
      const r = o.result;
      if (o.ok && r && typeof r === "object" && "ok" in r && (r as { ok?: unknown }).ok === false) {
        return { ...o, ok: false, exitCode: 1 };
      }
      return o;
    };

    const biz = await runCli({ registry: reg, executor, adaptStatus: adapt }, ["biz", "check", "--fields", "diagnostics"]);
    expect(biz).toMatchObject({ ok: false, exitCode: 1, result: { diagnostics: [{ message: "Resource missing" }] } });
    // Core audited a completed execution; host mapped the business payload to exit code 1.
    const outcomes = sink.records.filter((r) => r.phase === "outcome");
    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({ outcome: "ok", executionState: "executed" });

    // Protocol exception audits as error and keeps full error document.
    const err = await runCli({ registry: reg, executor, adaptStatus: adapt }, ["biz", "check", "--failProtocol", "--fields", "diagnostics"]);
    expect(err).toMatchObject({ ok: false, exitCode: 1, result: { error: true, code: "MODULE_EXECUTE_ERROR" } });
    const outcomesAfter = sink.records.filter((r) => r.phase === "outcome");
    expect(outcomesAfter[1]).toMatchObject({ outcome: "error", errorCode: "MODULE_EXECUTE_ERROR" });

    // fail_closed audit post-commit failure propagates structured recovery without --fields stripping it.
    const failingExecutor = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditFailurePolicy: "fail_closed",
      auditSink: { record: (entry) => ({ acknowledged: entry.phase === "intent" }) },
    });
    const auditFail = await runCli({ registry: reg, executor: failingExecutor, adaptStatus: adapt }, ["biz", "check", "--fields", "data"]);
    expect(auditFail.ok).toBe(false);
    expect(auditFail.result).toMatchObject({
      error: true,
      recovery: { audit_status: "post_commit_failed", executed: true },
    });

    // fail_open preserves adapted business failure + --fields while emitting audit_diagnostic to stderr.
    const stderrLines: string[] = [];
    const failOpenExecutor = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditFailurePolicy: "fail_open",
      auditSink: { record: (entry) => ({ acknowledged: entry.phase === "intent" }) },
    });
    const failOpenRes = await runCli(
      { registry: reg, executor: failOpenExecutor, adaptStatus: adapt, stderr: { write: (s) => stderrLines.push(s) } },
      ["biz", "check", "--fields", "data"],
    );
    expect(failOpenRes).toMatchObject({ ok: false, exitCode: 1, result: { data: null } });
    const diagLine = stderrLines.join("").split(/\r?\n/).find((l) => l.startsWith('{"audit_diagnostic"'));
    expect(diagLine).toBeDefined();
    expect(JSON.parse(diagLine ?? "{}").audit_diagnostic).toMatchObject({ audit_status: "dropped_fail_open", executed: true });
  });
  it("prevents state leakage between sequential requests and redacts sensitive option parse diagnostics", async () => {
    const { getCliIdentity } = await import("../../src/cli/access.js");
    const app = new APCore();
    await app.register("sec.check", {
      description: "Sensitive check",
      inputSchema: {
        type: "object",
        properties: {
          pin: { type: "integer", "x-sensitive": true },
          token: { type: "string", minLength: 8, "x-sensitive": true },
          tier: { type: "string", enum: ["gold", "silver"], "x-sensitive": true, "x-cli-positional": 1 },
        },
      },
      outputSchema: { type: "object" },
      execute: (_, ctx) => ({ id: ctx.identity?.id ?? null, ok: true, extra: 42 }),
    });
    const host = { registry: app.registry, executor: app.executor };

    // Sensitive integer parse failure must not leak raw input on stdout or stderr
    const stderr: string[] = [];
    const badPin = await runCli(
      { ...host, stderr: { write: (s) => stderr.push(s) } },
      ["sec", "check", "--pin", "SUPER_SECRET_PIN"],
    );
    expect(badPin.ok).toBe(false);
    expect(badPin.exitCode).toBe(2);
    expect(JSON.stringify(badPin)).not.toContain("SUPER_SECRET_PIN");
    expect(stderr.join("")).not.toContain("SUPER_SECRET_PIN");

    // Sensitive positional enums are rejected without echoing raw input or choices
    const badTier = await runCli(host, ["sec", "check", "SUPER_SECRET_TIER"]);
    expect(badTier.ok).toBe(false);
    expect(badTier.exitCode).toBe(2);
    expect(JSON.stringify(badTier)).not.toContain("SUPER_SECRET_TIER");

    // Sequential request isolation: identity and --fields from request 1 must not leak to request 2
    const r1 = await runCli(host, ["--identity-id", "alice", "sec", "check", "--fields", "id"]);
    expect(r1).toMatchObject({ ok: true, exitCode: 0, result: { id: "alice" } });
    expect(getCliIdentity()).toBeNull();
    const r2 = await runCli(host, ["sec", "check"]);
    expect(r2).toMatchObject({ ok: true, exitCode: 0, result: { id: null, ok: true, extra: 42 } });
  });
  it("scopes group help and supports help subcommand in runCli", async () => {
    const app = new APCore();
    await app.register("alpha.run", {
      description: "Alpha run",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute: () => ({}),
    });
    await app.register("beta.run", {
      description: "Beta run",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      execute: () => ({}),
    });
    const host = {
      registry: app.registry,
      executor: app.executor,
      progName: "multi",
      version: "2.0.0",
      commands: { "alpha.run": { path: ["alpha", "run"], aliases: ["alpha:run"] } },
    };
    const groupHelp = await runCli(host, ["alpha", "--help"]);
    expect(groupHelp).toMatchObject({
      ok: true,
      exitCode: 0,
      result: {
        name: "multi",
        version: "2.0.0",
        commands: [{ moduleId: "alpha.run", path: ["alpha", "run"] }],
      },
    });
    const leafHelpSubcmd = await runCli(host, ["help", "alpha:run"]);
    expect(leafHelpSubcmd).toMatchObject({
      ok: true,
      exitCode: 0,
      result: { moduleId: "alpha.run", path: ["alpha", "run"] },
    });
    const unknownSubcmd = await runCli(host, ["alpha", "nope"]);
    expect(unknownSubcmd).toMatchObject({ ok: false, exitCode: 2, result: { error: true, code: "commander.unknownCommand" } });
  });
  it("cleans up a cooperative deadline and respects pre-dispatch cancellation", async () => {
    const app = new APCore();
    let count = 0;
    await app.register("local.wait", {
      description: "Wait",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      async execute(_, ctx) {
        count++;
        await new Promise<void>((resolve) =>
          ctx.signal.addEventListener("abort", () => resolve(), { once: true }),
        );
        ctx.cancelToken?.check();
        return {};
      },
    });
    const opts = { registry: app.registry, executor: app.executor };
    const cancelled = await runCli({ ...opts, signal: AbortSignal.abort() }, ["local", "wait"]);
    expect(cancelled).toMatchObject({ ok: false, result: { code: "EXECUTION_CANCELLED" } });
    expect(count).toBe(0);
    const timed = await runCli({ ...opts, timeoutMs: 20 }, ["local", "wait"]);
    expect(timed).toMatchObject({ ok: false, result: { code: "MODULE_TIMEOUT" } });
    expect(count).toBe(1);
  });
});

describe("route validation", () => {
  it("rejects duplicate and shadowed routes in either registration order", async () => {
    const { GroupedModuleGroup } = await import("../../src/cli/cli.js");
    for (const pair of [
      ["build", "build"],
      ["file.build", "file.build"],
      ["file", "file.build"],
    ]) {
      for (const names of [pair, [...pair].reverse()]) {
        const app = new APCore();
        for (const [index, alias] of names.entries()) {
          await app.register("app.task" + index, {
            description: "Build",
            metadata: { display: { cli: { alias } } },
            inputSchema: { type: "object" },
            outputSchema: { type: "object" },
            execute: () => ({}),
          });
        }
        const host = { registry: app.registry, executor: app.executor };
        expect(() => createCli(host)).toThrow(/conflict/);
        const grouped = new GroupedModuleGroup(app.registry, app.executor, 1000, undefined, 1);
        expect(() => grouped.listCommands()).toThrow(/conflict/);
      }
    }
  });
  it("rejects invalid IDs and reserved host flags before dispatch", async () => {
    const call = vi.fn();
    for (const [moduleId, key] of [
      ["bad:id", "name"],
      ["app.task", "json"],
      ["app.task", "help"],
      ["app.task", "version"],
    ]) {
      const registry = {
        list: () => [moduleId],
        getDefinition: () => ({
          moduleId,
          description: "Task",
          name: null,
          inputSchema: { type: "object", properties: { [key]: { type: "string" } } },
        }),
      };
      const outcome = await runCli({ registry, executor: { call } }, ["app", "task"]);
      expect(outcome).toMatchObject({ ok: false, exitCode: 2, result: { code: "GENERAL_INVALID_INPUT" } });
    }
    expect(call).not.toHaveBeenCalled();
  });
  it("exposes schema-defined positions and applies field selection to an envelope", async () => {
    const app = new APCore();
    await app.register("app.echo", {
      description: "Echo",
      inputSchema: { type: "object", properties: { value: { type: "string", "x-cli-positional": 1 } } },
      outputSchema: { type: "object" },
      execute: ({ value }) => ({ value, other: 1 }),
    });
    const host = { registry: app.registry, executor: app.executor };
    expect((await runCli(host, ["app", "echo", "--help", "--json"])).result).toMatchObject({
      positional: ["value"],
    });
    const write = vi.fn();
    const out = await runCli({ ...host, stdout: { write }, envelope: true }, [
      "app",
      "echo",
      "ok",
      "--fields",
      "value",
    ]);
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(out);
    expect(out.result).toEqual({ value: "ok" });
  });
});

describe("embedded createCli compatibility", () => {
  it("reads health through the supplied executor and sends JSON to the host writer", async () => {
    const { app, host } = await fixture();
    const { registerSysModules, MetricsCollector } = await import("../../src/ops/index.js");
    const metricsCollector = new MetricsCollector();
    await registerSysModules(app.registry, { metricsCollector });
    metricsCollector.recordCall("example.assets.build");
    const write = vi.fn();
    const read = async (...args: string[]) => {
      const cli = createCli({ ...host, builtins: true, stdout: { write } });
      await cli.parseAsync(["apcli", "health", ...args, "--format", "json"], { from: "user" });
      return JSON.parse(write.mock.lastCall![0]);
    };
    const filtered = await read();
    expect(filtered.summary.healthy).toBe(1);
    expect(filtered.modules).not.toContainEqual(expect.objectContaining({ status: "healthy" }));
    expect((await read("--all")).modules).toContainEqual({
      module_id: "example.assets.build", status: "healthy", error_rate: 0,
    });
    expect(await read("example.assets.build", "--errors", "0")).toMatchObject({
      total_calls: 1, error_count: 0, status: "healthy",
    });
  });

  it.each([
    ["acl", "status", "--format", "json"],
    ["completion", "bash"],
    ["describe-pipeline", "--format", "json"],
  ])("routes %s to the host", async (...args) => {
    const { host } = await fixture();
    const write = vi.fn();
    const command = createCli({ ...host, builtins: true, apcli: true, stdout: { write } });
    const parsed = command.parseAsync(["apcli", ...args], { from: "user" });
    if (args[0] === "acl") await expect(parsed).rejects.toMatchObject({ code: 0 });
    else await parsed;
    expect(write).toHaveBeenCalled();
  });

  it("keeps documentation links and roff output for existing hosts", async () => {
    const { setDocsUrl } = await import("../../src/cli/main.js");
    const { host } = await fixture();
    const write = vi.fn();
    setDocsUrl("https://docs.example.org/");
    try {
      const command = createCli({ ...host, stdout: { write } });
      await expect(command.parseAsync(["assets", "build", "--help"], { from: "user" }))
        .rejects.toMatchObject({ exitCode: 0 });
      const help = write.mock.calls.flat().join("");
      expect(help).toContain("https://docs.example.org/commands/example.assets.build");
      expect(help).not.toContain("--cache (default: false)");
      const man = createCli({ ...host, stdout: { write } });
      await expect(man.parseAsync(["--help", "--man"], { from: "user" })).rejects.toMatchObject({ code: 0 });
      expect(write.mock.calls.flat().join("")).toContain(".TH");
    } finally {
      setDocsUrl(null);
    }
  });
});

describe("flagNaming strategy", () => {
  it("converts camelCase, acronyms, digits and booleans to kebab-case while keeping explicit flags first", async () => {
    const app = new APCore();
    const execute = vi.fn((args: Record<string, unknown>) => args);
    await app.register("demo.init", {
      description: "Initialize workspace",
      inputSchema: {
        type: "object",
        properties: {
          zeroConfig: { type: "boolean" },
          cacheDir: { type: "string" },
          skillDir: { type: "string" },
          outDir: { type: "string" },
          APIKey: { type: "string" },
          parseHTMLString: { type: "boolean" },
          embedPngBase64: { type: "boolean" },
          http2Enabled: { type: "boolean" },
          foo_barBaz: { type: "string" },
        },
      },
      outputSchema: { type: "object" },
      execute,
    });

    // Default behavior preserves camelCase
    const defaultHost = { registry: app.registry, executor: app.executor, stripPrefix: "demo" };
    const defaultRes = await runCli(defaultHost, ["init", "--zeroConfig", "--cacheDir", "/tmp/c"]);
    expect(defaultRes).toMatchObject({ ok: true, result: { zeroConfig: true, cacheDir: "/tmp/c" } });

    // kebab-case mode converts all unmapped properties and honors explicit flags override
    const kebabHost = {
      ...defaultHost,
      flagNaming: "kebab-case" as const,
      commands: {
        "demo.init": {
          flags: { outDir: "out" },
        },
      },
    };
    const res = await runCli(kebabHost, [
      "init",
      "--zero-config",
      "--cache-dir", "/tmp/cache",
      "--skill-dir", ".agents/skills",
      "--out", "dist",
      "--api-key", "k1",
      "--no-parse-html-string",
      "--embed-png-base64",
      "--http2-enabled",
      "--no-http2-enabled",
      "--foo-bar-baz", "v",
    ]);
    expect(res).toMatchObject({
      ok: true,
      exitCode: 0,
      result: {
        zeroConfig: true,
        cacheDir: "/tmp/cache",
        skillDir: ".agents/skills",
        outDir: "dist",
        APIKey: "k1",
        parseHTMLString: false,
        embedPngBase64: true,
        http2Enabled: false,
        foo_barBaz: "v",
      },
    });

    // JSON discovery and Commander --help text stay consistent
    const jsonHelp = await runCli(kebabHost, ["init", "--help", "--json"]);
    expect(jsonHelp.result).toMatchObject({
      flags: {
        outDir: "out",
        zeroConfig: "zero-config",
        cacheDir: "cache-dir",
        skillDir: "skill-dir",
        APIKey: "api-key",
        parseHTMLString: "parse-html-string",
        embedPngBase64: "embed-png-base64",
        http2Enabled: "http2-enabled",
        foo_barBaz: "foo-bar-baz",
      },
    });

    const helpChunks: string[] = [];
    const cli = createCli({ ...kebabHost, stdout: { write: (s) => helpChunks.push(s) } });
    await expect(cli.parseAsync(["init", "--help"], { from: "user" })).rejects.toMatchObject({ exitCode: 0 });
    const helpText = helpChunks.join("");
    expect(helpText).toContain("--zero-config");
    expect(helpText).toContain("--cache-dir");
    expect(helpText).toContain("--out");
    expect(helpText).toContain("--api-key");
    expect(helpText).toContain("--embed-png-base64");
    expect(helpText).not.toContain("--zeroConfig");
    expect(helpText).not.toContain("--out-dir");

    // Per-command flagNaming overrides host-level flagNaming
    const overridden = await runCli(
      { ...kebabHost, commands: { "demo.init": { flagNaming: "default" } } },
      ["init", "--zeroConfig"],
    );
    expect(overridden).toMatchObject({ ok: true, result: { zeroConfig: true } });
  });

  it("detects flag collisions, boolean negation collisions, reserved flags and invalid naming early", async () => {
    const app = new APCore();
    await app.register("col.dup", {
      description: "Duplicate kebab",
      inputSchema: { type: "object", properties: { useCache: { type: "boolean" }, use_cache: { type: "boolean" } } },
      outputSchema: { type: "object" },
      execute: () => ({}),
    });
    expect(() => createCli({ registry: app.registry, executor: app.executor, flagNaming: "kebab-case" })).toThrow(/collision/i);
    // Explicit override resolves the collision
    expect(() => createCli({
      registry: app.registry,
      executor: app.executor,
      flagNaming: "kebab-case",
      commands: { "col.dup": { flags: { useCache: "cache" } } },
    })).not.toThrow();

    const appNeg = new APCore();
    await appNeg.register("col.neg", {
      description: "Negation collision",
      inputSchema: { type: "object", properties: { zeroConfig: { type: "boolean" }, noZeroConfig: { type: "string" } } },
      outputSchema: { type: "object" },
      execute: () => ({}),
    });
    expect(() => createCli({ registry: appNeg.registry, executor: appNeg.executor, flagNaming: "kebab-case" })).toThrow(/collision/i);

    for (const reservedProp of ["dryRun", "logLevel", "identityId", "allOptions"]) {
      const appRes = new APCore();
      await appRes.register("col.res", {
        description: "Reserved kebab",
        inputSchema: { type: "object", properties: { [reservedProp]: { type: "string" } } },
        outputSchema: { type: "object" },
        execute: () => ({}),
      });
      expect(() => createCli({ registry: appRes.registry, executor: appRes.executor, flagNaming: "kebab-case" })).toThrow(/conflict|reserved/i);
    }

    // Invalid flagNaming throws early
    expect(() => createCli({
      registry: appNeg.registry,
      executor: appNeg.executor,
      flagNaming: "snake_case" as never,
    })).toThrow(/flagNaming/i);
  });
});
