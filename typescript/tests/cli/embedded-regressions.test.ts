import { readFileSync } from "node:fs";
import { APCore, AllowAllAuthorizer, Executor } from "apcore-js";
import { describe, expect, it, vi } from "vitest";
import { createCli, runCli, type CliOutcome } from "../../src/cli/embedded.js";

const cases = JSON.parse(readFileSync(
  new URL("../../../conformance/cli/fixtures/projection_and_redaction.json", import.meta.url), "utf8",
)) as {
  schema: Record<string, unknown>;
  invalid_args: string[][];
  composed: { schema: Record<string, unknown>; args: string[] }[];
  projection: { fields: string; expected: Record<string, unknown> }[];
};
const payload = { failed: true, data: 42, other: "unselected" };

async function fixture(inputSchema: Record<string, unknown> = { type: "object" }) {
  const app = new APCore();
  const execute = vi.fn((_input: Record<string, unknown>) => payload);
  await app.register("alpha.run", {
    description: "Test projection", inputSchema, outputSchema: { type: "object" }, execute,
  });
  return { host: { registry: app.registry, executor: app.executor }, execute };
}

function rejectedWrite(error: Error) {
  const pending = Promise.reject(error);
  // Observe the rejection even when a broken parser discards its promise.
  void pending.catch(() => {});
  return pending;
}

describe("embedded host compatibility", () => {
  // P0-01. Explicit empty selectors were equivalent to no selector in 0.4.0.
  it.each([[], ["--fields="], ["--fields", ""]].map(args => ({ args })))(
    "keeps the original legacy adapt input for $args", async ({ args }) => {
      const { host, execute } = await fixture();
      const adapt = vi.fn((o: CliOutcome) =>
        (o.result as typeof payload).failed ? { ...o, ok: false, exitCode: 9 } : o);
      const r = await runCli({ ...host, adapt }, ["alpha", "run", ...args]);
      expect(r).toMatchObject({ ok: false, exitCode: 9, result: payload });
      expect(adapt).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ result: payload }));
      expect(execute).toHaveBeenCalledTimes(1);
    },
  );

  // P1-01. A prototype serializer can be the only boundary hiding private fields.
  it.each([true, false])("preserves legacy adapter serialization with envelope=%s", async (envelope) => {
    const { host, execute } = await fixture();
    class Custom {
      readonly debug = "PRIVATE_DEBUG";
      constructor(readonly result: unknown) {}
      get ok() { return false; }
      get exitCode() { return 9; }
      toJSON() { return { ok: this.ok, exitCode: this.exitCode, result: this.result }; }
    }
    const adapt = vi.fn((o: CliOutcome) => new Custom(o.result));
    const write = vi.fn();
    const r = await runCli({ ...host, adapt, envelope, stdout: { write } }, ["alpha", "run"]);
    expect(write).toHaveBeenCalledOnce();
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? { ok: false, exitCode: 9, result: payload } : payload);
    expect(r).toBe(adapt.mock.results[0].value);
    expect(adapt).toHaveBeenCalledOnce();
    expect(execute).toHaveBeenCalledOnce();
  });

  it("does not access unrelated getters in plain output", async () => {
    const { host } = await fixture();
    const debug = vi.fn(() => { throw new Error("unexpected access"); });
    const adapt = (o: CliOutcome) => ({ ...o, get debug() { return debug(); } });
    const r = await runCli({ ...host, adapt }, ["alpha", "run"]);
    expect(debug).not.toHaveBeenCalled();
    expect(r.ok).toBe(true);
    expect(r.result).toEqual(payload);
  });

  it.each(["hidden", "inherited"])("preserves the legacy envelope when result is %s", async mode => {
    const { host, execute } = await fixture();
    class Legacy {
      readonly ok = true;
      readonly exitCode = 0;
      readonly meta = "safe";
      get result() { return "PRIVATE_BODY"; }
    }
    const adapt = vi.fn((o: CliOutcome) => mode === "inherited" ? new Legacy()
      : Object.defineProperty({ ...o, meta: "safe" }, "result", { value: "PRIVATE_BODY", enumerable: false }));
    const write = vi.fn();
    const r = await runCli({ ...host, adapt, envelope: true, stdout: { write } }, ["alpha", "run"]);
    expect(r.result).toBe("PRIVATE_BODY");
    expect(write).toHaveBeenCalledOnce();
    const wire = JSON.parse(write.mock.calls[0][0]);
    expect(wire).toMatchObject({ ok: true, exitCode: 0, meta: "safe" });
    expect(wire).not.toHaveProperty("result");
    expect(JSON.stringify(r)).not.toContain("PRIVATE_BODY");
    expect(adapt).toHaveBeenCalledOnce();
    expect(execute).toHaveBeenCalledOnce();
  });

  it("preserves class redaction and per-request status on a shared frozen adapter result", async () => {
    const { host, execute } = await fixture();
    class Shared {
      readonly debug = "PRIVATE_DEBUG";
      readonly ok = true;
      readonly exitCode = 0;
      readonly result = { data: 42 };
      #label = "public";
      toJSON() { return { ok: true, exitCode: 0, result: this.result, label: this.#label }; }
    }
    const shared = Object.freeze(new Shared());
    const adapt = vi.fn(() => shared);
    const statuses = [{ ok: false, exitCode: 9 }, { ok: false, exitCode: 12 }];
    const responses = await Promise.all(statuses.map(async status => {
      const write = vi.fn();
      const response = await runCli({ ...host, adaptStatus: () => status, adapt, stdout: { write }, envelope: true },
        ["alpha", "run", "--fields", "data"]);
      expect(write).toHaveBeenCalledOnce();
      expect(JSON.parse(write.mock.calls[0][0])).toEqual({ ...status, result: shared.result, label: "public" });
      return response;
    }));
    expect(responses).toMatchObject(statuses);
    expect(shared).toMatchObject({ ok: true, exitCode: 0 });
    expect(adapt).toHaveBeenCalledTimes(2);
    expect(execute).toHaveBeenCalledTimes(2);
  });

  it.each([true, false])("retains getter status with envelope=%s", async (envelope) => {
    const { host, execute } = await fixture();
    class Failure {
      constructor(readonly result: unknown) {}
      get ok() { return false; }
      get exitCode() { return 7; }
    }
    const adapt = vi.fn((o: CliOutcome) => new Failure(o.result));
    const write = vi.fn();
    const r = await runCli({ ...host, adapt, envelope, stdout: { write } }, ["alpha", "run", "--fields", "data"]);
    expect(r).toMatchObject({ ok: false, exitCode: 7, result: { data: 42 } });
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? r : r.result);
    expect(adapt).toHaveBeenCalledTimes(1);
    expect(execute).toHaveBeenCalledTimes(1);
  });

  it.each(["wrap", "string"])("preserves 0.4.0 adapt input and output (%s)", async (mode) => {
    const { host } = await fixture();
    const adapt = vi.fn((o: CliOutcome) => ({
      ...o, result: mode === "wrap" ? { payload: o.result } : JSON.stringify(o.result),
    }));
    const r = await runCli({ ...host, adapt }, ["alpha", "run", "--fields", "data"]);
    expect(adapt.mock.calls[0][0].result).toEqual({ data: 42 });
    expect(r.result).toEqual(mode === "wrap" ? { payload: { data: 42 } } : '{"data":42}');
  });

  it.each(cases.projection)("classifies before projecting '$fields' and adapting once", async ({ fields, expected }) => {
    const { host, execute } = await fixture();
    const adaptStatus = vi.fn((o: CliOutcome) => ({ ok: false, exitCode: o.result ? 17 : 1 }));
    const adapt = vi.fn((o: CliOutcome) => ({ ...o, ok: true, exitCode: 0, result: { payload: o.result } }));
    const r = await runCli({ ...host, adaptStatus, adapt }, ["alpha", "run", "--fields", fields]);
    expect(adaptStatus).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ result: payload }));
    expect(adapt).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ ok: false, exitCode: 17, result: expected }));
    expect(r).toMatchObject({ ok: false, exitCode: 17, result: { payload: expected } });
    expect(execute).toHaveBeenCalledTimes(1);
  });

  it.each([0, -1, 256, NaN])("rejects invalid failure status %s", async (exitCode) => {
    const { host, execute } = await fixture();
    const adaptStatus = vi.fn(() => ({ ok: false, exitCode }));
    const r = await runCli({ ...host, adaptStatus }, ["alpha", "run", "--fields", "data"]);
    expect(r).toMatchObject({ ok: false, exitCode: 1, result: { code: "CLI_OUTPUT_INVALID" } });
    expect(adaptStatus).toHaveBeenCalledTimes(1);
    expect(execute).toHaveBeenCalledTimes(1);
  });

  it("never classifies discovery or protocol errors as business results", async () => {
    const { host } = await fixture();
    const adaptStatus = vi.fn(() => ({ ok: true, exitCode: 0 }));
    const executor = { call: async () => { throw Object.assign(new Error("denied"), { code: "ACL_DENIED" }); } };
    const opts = { ...host, executor, adaptStatus };
    for (const args of [["--help"], ["bad"], ["alpha", "run", "--fields", "data"]]) {
      const response = await runCli(opts, args);
      if (args[0] === "alpha") expect(response.result).toMatchObject({ code: "ACL_DENIED" });
    }
    expect(adaptStatus).not.toHaveBeenCalled();
  });

  // P1-03. The diagnostic channel cannot reclassify a completed call.
  it.each([
    { mode: "throw", envelope: false, exitCode: 0 },
    { mode: "reject", envelope: true, exitCode: 9 },
    { mode: "absent", envelope: true, exitCode: 0 },
  ])("keeps the fail_open result after stderr $mode", async ({ mode, envelope, exitCode }) => {
    const { host, execute } = await fixture();
    const executor = new Executor({
      registry: host.registry, authorizer: new AllowAllAuthorizer(), auditFailurePolicy: "fail_open",
      auditSink: { record: entry => ({ acknowledged: entry.phase === "intent" }) },
    });
    const status = { ok: exitCode === 0, exitCode };
    const adaptStatus = vi.fn(() => status);
    const adapt = vi.fn((o: CliOutcome) => o);
    const write = vi.fn();
    const stderr = mode === "absent" ? undefined : {
      write() {
        if (mode === "reject") return rejectedWrite(new Error("EPIPE"));
        throw new Error("EPIPE");
      },
    };
    const r = await runCli({ ...host, executor, stderr, adaptStatus, adapt, envelope, stdout: { write } },
      ["alpha", "run", "--fields", "data"]);
    const business = { ...status, moduleId: "alpha.run", result: { data: 42 } };
    expect(r).toMatchObject({ ...business, auditDiagnostic: {
      executed: true, retryable: false, audit_id: expect.any(String), audit_status: "dropped_fail_open",
      module_outcome: "ok", execution_state: "executed",
    } });
    expect(write).toHaveBeenCalledOnce();
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? business : business.result);
    expect(execute).toHaveBeenCalledTimes(1);
    expect(adaptStatus).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ result: payload }));
    expect(adapt).toHaveBeenCalledOnce();
  });

  // P1-04. Fallback must not trust the adapter's potentially mutated document.
  it.each([
    { mode: "throw", envelope: true },
    { mode: "bigint", envelope: false },
  ])("retains fail_closed recovery after adapter $mode", async ({ mode, envelope }) => {
    const { host, execute } = await fixture();
    const executor = new Executor({
      registry: host.registry, authorizer: new AllowAllAuthorizer(), auditFailurePolicy: "fail_closed",
      auditSink: { record: entry => ({ acknowledged: entry.phase === "intent" }) },
    });
    const adaptStatus = vi.fn(() => ({ ok: true, exitCode: 0 }));
    const write = vi.fn();
    const adapt = vi.fn((o: CliOutcome) => {
      const doc = o.result as { recovery: Record<string, unknown> };
      doc.recovery.audit_id = "PRIVATE_MODIFIED";
      if (mode === "throw") throw new Error("PRIVATE_FORMAT");
      return { ...o, result: { ...doc, value: 1n } };
    });
    const r = await runCli({
      ...host, executor, adapt, adaptStatus, envelope, stdout: { write },
      exitCodes: { AUDIT_POST_COMMIT_FAILED: 29, CLI_OUTPUT_INVALID: 34 },
    }, ["alpha", "run", "--fields", "data"]);
    expect(r).toMatchObject({ ok: false, exitCode: 29, moduleId: "alpha.run", result: {
      code: "AUDIT_POST_COMMIT_FAILED", exit_code: 29, retryable: false, recovery: {
        executed: true, execution_state: "executed", audit_status: "post_commit_failed",
        audit_id: expect.any(String), attempt_id: expect.any(String), trace_id: expect.any(String),
        module_outcome: "ok", module_error_code: null, retryable: false,
      },
    } });
    expect(write).toHaveBeenCalledOnce();
    expect(write.mock.calls[0][0]).not.toContain("PRIVATE_");
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? r : r.result);
    expect(execute).toHaveBeenCalledOnce();
    expect(adapt).toHaveBeenCalledOnce();
    expect(adaptStatus).not.toHaveBeenCalled();
  });

  it.each([
    { mode: "absent", envelope: true },
    { mode: "throw", envelope: true },
    { mode: "absent", envelope: false },
    { mode: "throw", envelope: false },
  ])("keeps fail_open recovery off the legacy wire with stderr $mode and envelope=$envelope", async ({ mode, envelope }) => {
    const { host, execute } = await fixture();
    const executor = new Executor({
      registry: host.registry, authorizer: new AllowAllAuthorizer(), auditFailurePolicy: "fail_open",
      auditSink: { record: entry => ({ acknowledged: entry.phase === "intent" }) },
    });
    const readModuleId = vi.fn((): string => { throw new Error("unexpected getter access"); });
    class Legacy {
      readonly ok = true;
      readonly exitCode = 0;
      readonly result = envelope ? "PRIVATE_BODY" : "public";
      #label = "public";
      get moduleId() { return readModuleId(); }
      toJSON() { return { ok: true, exitCode: 0, result: this.#label }; }
    }
    const shared = Object.freeze(new Legacy());
    const adapt = vi.fn(() => shared);
    const stderr = mode === "absent" ? undefined : { write() { throw new Error("EPIPE"); } };
    const write = vi.fn();
    const r = await runCli({ ...host, executor, adapt, stderr, envelope, stdout: { write } }, ["alpha", "run"]);
    const safe = { ok: true, exitCode: 0, result: "public" };
    expect(JSON.parse(write.mock.calls[0][0])).toEqual(envelope ? safe : safe.result);
    expect(JSON.parse(JSON.stringify(r))).toEqual(safe);
    expect(r.auditDiagnostic).toMatchObject({ audit_status: "dropped_fail_open", executed: true, retryable: false });
    expect(Object.keys(r)).not.toContain("auditDiagnostic");
    expect(shared).not.toHaveProperty("auditDiagnostic");
    expect(readModuleId).not.toHaveBeenCalled();
    expect(adapt).toHaveBeenCalledOnce();
    expect(execute).toHaveBeenCalledOnce();
  });

  it("resolves every help segment and rejects unknown paths without execution", async () => {
    const { host, execute } = await fixture();
    for (const args of [["help", "alpha", "run"], ["alpha", "help", "run"], ["--json", "help", "alpha", "run"]]) {
      expect((await runCli(host, args)).result).toMatchObject({ moduleId: "alpha.run", inputSchema: {} });
    }
    for (const args of [["help", "alpha", "wrong"], ["help", "alpha", "run", "more"]]) {
      expect(await runCli(host, args)).toMatchObject({ ok: false, result: { code: "commander.unknownCommand" } });
    }
    expect(execute).not.toHaveBeenCalled();
  });

  it("derives, overrides and checks flags against composed properties", async () => {
    const { host, execute } = await fixture({
      type: "object", allOf: [{ properties: { useCache: { type: "boolean" }, outDir: { type: "string" } } }],
    });
    const opts = { ...host, flagNaming: "kebab-case" as const, commands: { "alpha.run": { flags: { outDir: "out" } } } };
    expect((await runCli(opts, ["alpha", "run", "--help"])).result).toMatchObject({
      flags: { useCache: "use-cache", outDir: "out" },
    });
    expect((await runCli(opts, ["alpha", "run", "--no-use-cache", "--out", "dest"])).ok).toBe(true);
    expect(execute.mock.calls[0][0]).toEqual({ useCache: false, outDir: "dest" });
    expect(() => createCli({ ...opts, commands: { "alpha.run": { flags: { outDir: "no-use-cache" } } } })).toThrow(/collision/);
  });

  // P2-01. Never detach a rejected diagnostic write from its host request.
  it.each(["throw", "reject"])("propagates parser stderr %s as host I/O", async (mode) => {
    const { host, execute } = await fixture(cases.schema);
    const error = new Error("EPIPE");
    const write = vi.fn(() => {
      if (mode === "throw") throw error;
      return rejectedWrite(error);
    });
    const stdout = { write: vi.fn() };
    for (const args of [["alpha", "run", "--pin", "PRIVATE_PIN"], ["help", "alpha", "bad"], ["unknown"]]) {
      await expect(runCli({ ...host, stdout, stderr: { write } }, args)).rejects.toBe(error);
    }
    expect(execute).not.toHaveBeenCalled();
    expect(stdout.write).not.toHaveBeenCalled();
    expect(write).toHaveBeenCalledTimes(3);
  });

  it.each([
    { writer: "stderr", args: ["unknown"] },
    { writer: "stdout", args: ["alpha", "run", "--help"] },
  ])("awaits createCli $writer on $args", async ({ writer, args }) => {
    const { host, execute } = await fixture();
    const error = new Error("EPIPE");
    const write = vi.fn(() => rejectedWrite(error));
    const program = createCli({ ...host, [writer]: { write } });
    await expect(program.parseAsync(args, { from: "user" })).rejects.toBe(error);
    expect(write).toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
  });

  it("does not swallow a synchronous parser diagnostic failure", async () => {
    const { host, execute } = await fixture();
    const error = new Error("EPIPE");
    const program = createCli({ ...host, stderr: { write() { throw error; } } });
    expect(() => program.parse(["unknown"], { from: "user" })).toThrow(error);
    expect(execute).not.toHaveBeenCalled();
  });

  it("awaits a rejected assembly diagnostic before returning the reserved flag error", async () => {
    const { host, execute } = await fixture({ type: "object", properties: { format: { type: "string" } } });
    const error = new Error("EPIPE");
    const write = vi.fn(() => rejectedWrite(error));
    const stdout = { write: vi.fn() };
    await expect(runCli({ ...host, stderr: { write }, stdout }, ["alpha", "run"])).rejects.toBe(error);
    expect(write).toHaveBeenCalled();
    expect(stdout.write).not.toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
  });

  // P2-02. Sensitive flags keep the same error mapping as ordinary flags.
  it.each([false, true])("keeps enum flag validation with sensitive=%s", async (sensitive) => {
    const { host, execute } = await fixture({
      type: "object", properties: { tier: { type: "string", enum: ["gold", "silver"], "x-sensitive": sensitive } },
    });
    const write = vi.fn();
    const options = { ...host, exitCodes: { SCHEMA_VALIDATION_ERROR: 82, "commander.invalidArgument": 19 }, stderr: { write } };
    const r = await runCli(options, ["alpha", "run", "--tier", "PRIVATE_TIER"]);
    expect(r).toMatchObject({ ok: false, moduleId: "alpha.run", exitCode: 82, result: { code: "SCHEMA_VALIDATION_ERROR" } });
    if (sensitive) expect(JSON.stringify([r, write.mock.calls])).not.toContain("PRIVATE_");
    expect(execute).not.toHaveBeenCalled();
    expect((await runCli(options, ["alpha", "run", "--tier", "gold"])).ok).toBe(true);
    expect(execute.mock.calls[0][0]).toEqual({ tier: "gold" });
  });

  // P1-02. Exercise the projected parser itself, including injected executors.
  it("redacts sensitive nested choices from validation error details", async () => {
    const { host, execute } = await fixture({
      type: "object",
      properties: { obj: {
        type: "object", properties: { tier: { type: "string", enum: ["PRIVATE_CHOICE"], "x-sensitive": true } },
      } },
    });
    const write = vi.fn();
    const options = { ...host, stdout: { write }, stderr: { write }, exitCodes: { SCHEMA_VALIDATION_ERROR: 82 } };
    const args = ["alpha", "run", "--obj", '{"tier":"PRIVATE_BAD"}'];
    const r = await runCli(options, args);
    expect(r).toMatchObject({ ok: false, exitCode: 82, result: { code: "SCHEMA_VALIDATION_ERROR" } });
    await expect(createCli(options).parseAsync(args, { from: "user" })).rejects.toMatchObject({ code: 82 });
    expect(JSON.stringify([r, write.mock.calls])).not.toContain("PRIVATE_");
    expect(execute).not.toHaveBeenCalled();
  });

  it.each(["anyOf", "oneOf"])("accepts every valid sensitive enum branch of %s", async keyword => {
    const branch = (tier: string) => ({ properties: { tier: { type: "string", enum: [tier] } } });
    const { host, execute } = await fixture({
      type: "object", properties: { tier: { type: "string", "x-sensitive": true } },
      [keyword]: [branch("a"), branch("b")],
    });
    const write = vi.fn();
    const options = { ...host, stdout: { write }, stderr: { write } };
    for (const value of ["a", "b"]) {
      const r = await runCli(options, ["alpha", "run", "--tier", value]);
      expect(r.ok).toBe(true);
    }
    const rejected = await runCli(options, ["alpha", "run", "--tier", "PRIVATE_TIER"]);
    expect(rejected).toMatchObject({ ok: false, moduleId: "alpha.run", result: { code: "SCHEMA_UNION_NO_MATCH" } });
    expect(JSON.stringify([rejected, write.mock.calls])).not.toContain("PRIVATE_TIER");
    expect(execute.mock.calls.map(([input]) => input)).toEqual([{ tier: "a" }, { tier: "b" }]);

    const call = vi.fn(async (_id: string, input: Record<string, unknown>) => input);
    const injected = { ...options, executor: { call } };
    for (const value of ["a", "b"]) {
      const r = await runCli(injected, ["alpha", "run", "--tier", value]);
      expect(r).toMatchObject({ ok: true, result: { tier: value } });
    }
    expect(call).toHaveBeenCalledTimes(2);
  });

  const sensitiveCases = [
    ...cases.invalid_args.map(args => ({ schema: cases.schema, args })),
    ...cases.composed,
    {
      schema: { type: "object", allOf: [
        { properties: { pin: { type: "integer", "x-sensitive": true } } },
        { properties: { pin: { type: "integer", minimum: 1 } } },
      ] },
      args: ["--pin", "PRIVATE_PIN"],
    },
  ];
  it.each(sensitiveCases)("redacts $args and keeps parser codes (case %#)", async ({ args, schema }) => {
    const { host } = await fixture(schema);
    const call = vi.fn(async () => ({}));
    const write = vi.fn();
    const options = {
      ...host, executor: { call }, stderr: { write }, stdout: { write },
      exitCodes: { "commander.invalidArgument": 19, SCHEMA_VALIDATION_ERROR: 82 },
    };
    const r = await runCli(options, ["alpha", "run", ...args]);
    const parse = createCli(options).parseAsync(["alpha", "run", ...args], { from: "user" });
    if (args[0] === "--tier") {
      await expect(parse).rejects.toMatchObject({ code: 82 });
      expect(r).toMatchObject({ ok: false, moduleId: "alpha.run", exitCode: 82, result: { code: "SCHEMA_VALIDATION_ERROR" } });
    } else {
      await expect(parse).rejects.toMatchObject({ code: "commander.invalidArgument" });
      expect(r).toMatchObject({ ok: false, exitCode: 19, result: { code: "commander.invalidArgument" } });
    }
    expect(call).not.toHaveBeenCalled();
    expect(JSON.stringify([r, write.mock.calls])).not.toContain("PRIVATE_");
  });
});
