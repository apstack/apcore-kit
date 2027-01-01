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
