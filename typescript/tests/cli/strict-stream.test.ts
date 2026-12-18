import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { InMemoryAuditSink, AllowAllAuthorizer, Executor, Registry, STREAMING_MARKER, createAnnotations } from "apcore-js";
import type { AuditFailurePolicy, AuditRecord, AuditSink } from "apcore-js";
import { describe, expect, it, vi } from "vitest";
import { buildModuleCommand, createCli } from "../../src/cli/main.js";
import { AuditLogger, getAuditLogger, setAuditLogger } from "../../src/cli/security/audit.js";
import { stdioNodeArgs } from "../mcp/fixtures/stdio-node-args.js";

const moduleId = "test.completion";
const hasCompletion = "streamWithCompletion" in Executor.prototype;

type Failure = "validation" | "after" | null;

async function setup(
  entry: "generated" | "generic",
  failure: Failure = null,
  exitCodes?: Record<string, number>,
  inputSchema: Record<string, unknown> = { type: "object" },
  auditSink?: AuditSink,
  auditFailurePolicy: AuditFailurePolicy = "fail_closed",
) {
  let calls = 0;
  let streams = 0;
  const registry = new Registry();
  await registry.register(moduleId, {
    description: "Stream one module invocation",
    annotations: createAnnotations({ streaming: true }),
    [STREAMING_MARKER]: true,
    inputSchema,
    outputSchema: { type: "object", ...(failure === "validation" ? { required: ["absent"] } : {}) },
    execute: () => { calls++; return { result: "atomic" }; },
    async *stream() { streams++; yield { result: "chunk" }; },
  } as never);
  const executor = auditSink
    ? new Executor({ registry, governed: true, authorizer: new AllowAllAuthorizer(), auditSink, auditFailurePolicy })
    : Executor.fromRegistry(registry, { authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
  if (failure === "after") executor.addOutcomeObserver({ observe() { throw new Error("private-after-cause"); } });
  const exit = vi.fn();
  const previousLogger = getAuditLogger();
  const descriptor = registry.getDefinition(moduleId);
  if (!descriptor) throw new Error("The streaming test module is not registered");
  const command = entry === "generated"
    ? buildModuleCommand(descriptor, executor, 1000, undefined, undefined, { exit, exitCodes })
    : createCli({ registry, executor, exit, exitCodes });
  const auditDirectory = mkdtempSync(join(tmpdir(), "apcore-cli-strict-"));
  const auditFile = join(auditDirectory, "audit.jsonl");
  setAuditLogger(new AuditLogger(auditFile));
  let stdoutFlushed = 0;
  const stdout = vi.spyOn(process.stdout, "write").mockImplementation((_chunk, encoding, callback) => {
    const done = typeof encoding === "function" ? encoding : callback;
    if (done) setImmediate(() => {
      stdoutFlushed++;
      done();
    });
    return true;
  });
  const stderr = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
  vi.spyOn(console, "warn").mockImplementation(() => undefined);
  const prefix = entry === "generic" ? ["apcli", "exec", moduleId] : [];
  return {
    run: (flags: string[]) => command.parseAsync([...prefix, ...flags], { from: "user" }),
    counts: () => ({ calls, streams }), exit,
    stdout: () => stdout.mock.calls.map(([chunk]) => String(chunk)).join(""),
    stdoutFlushed: () => stdoutFlushed,
    stderr: () => stderr.mock.calls.map(([chunk]) => String(chunk)).join(""),
    audit: () => readFileSync(auditFile, "utf8").trim().split("\n").map((line) => JSON.parse(line)),
    close() {
      setAuditLogger(previousLogger);
      rmSync(auditDirectory, { recursive: true, force: true });
      vi.restoreAllMocks();
    },
  };
}

describe.each(["generated", "generic"] as const)("governed audit via %s commands", (entry) => {
  it.each([
    ["fail_closed", "intent", false, "AUDIT_RESERVATION_FAILED"],
    ["fail_closed", "outcome", true, "AUDIT_POST_COMMIT_FAILED"],
    ["fail_open", "intent", true, null],
    ["fail_open", "outcome", true, null],
  ] as const)("projects %s audit loss at %s without changing the invocation result", async (policy, phase, executed, code) => {
    for (const flags of [[], ["--trace"], ["--stream"], ["--strict-stream"]]) {
      const records: AuditRecord[] = [];
      const app = await setup(entry, null, undefined, { type: "object" }, {
        record(record) { records.push(record); return { acknowledged: record.phase !== phase }; },
      }, policy);
      try {
        await app.run(["--format", "json", ...flags]);
        if (code) expect(app.exit).toHaveBeenCalledWith(1);
        else expect(app.exit).not.toHaveBeenCalled();
        const payload = JSON.parse(app.stderr());
        const diagnostic = code ? payload.recovery : payload.audit_diagnostic;
        const record = records.find((item) => item.phase === phase)!;
        expect(diagnostic).toEqual({
          ...(code ? { error_code: code } : {}),
          audit_id: record.auditId, attempt_id: record.attemptId, trace_id: record.traceId,
          idempotency_key: null, executed, execution_state: executed ? "executed" : "not_executed",
          commit_state: "not_applicable",
          audit_status: policy === "fail_open" ? "dropped_fail_open" : executed ? "post_commit_failed" : "reservation_failed",
          module_outcome: executed ? "ok" : "unknown", module_error_code: null, retryable: false,
        });
        const streaming = flags[0] === "--stream" || flags[0] === "--strict-stream";
        expect(app.counts()).toEqual({ calls: Number(executed && !streaming), streams: Number(executed && streaming) });
        if (!code) expect(JSON.parse(app.stdout()).result).toBe(streaming ? "chunk" : "atomic");
      } finally { app.close(); }
    }
  });
});

describe.each(["generated", "generic"] as const)("strict streaming via %s commands", (entry) => {
  it("selects the supported path before execution", async () => {
    const app = await setup(entry);
    try {
      await app.run(["--strict-stream"]);
      if (hasCompletion) {
        expect(app.stdout()).toBe('{"result":"chunk"}\n');
        expect(app.stdoutFlushed()).toBe(1);
        expect(app.exit).not.toHaveBeenCalled();
        expect(app.audit()).toMatchObject([{ status: "success", exit_code: 0 }]);
        expect(app.counts()).toEqual({ calls: 0, streams: 1 });
      } else {
        expect(app.stdout()).toBe("");
        expect(app.stderr()).toMatch(/strict streaming.*requires/i);
        expect(app.exit).toHaveBeenCalledWith(2);
        expect(app.audit()).toMatchObject([{ status: "error", exit_code: 2 }]);
        expect(app.counts()).toEqual({ calls: 0, streams: 0 });
      }
    } finally { app.close(); }
  });

  it.skipIf(!hasCompletion)(
    "keeps emitted JSONL and fails the audit on an output validation error", async () => {
      const app = await setup(entry, "validation");
      try {
        await app.run(["--strict-stream"]);
        expect(app.stdout()).toBe('{"result":"chunk"}\n');
        expect(app.stdoutFlushed()).toBe(1);
        expect(app.stderr()).toContain("Streaming");
        expect(app.stderr()).not.toContain("private-after-cause");
        expect(app.exit).toHaveBeenCalledWith(45);
        expect(app.audit()).toMatchObject([{ status: "error", exit_code: 45 }]);
        expect(app.counts()).toEqual({ calls: 0, streams: 1 });
      } finally { app.close(); }
    },
  );

  it.skipIf(!hasCompletion)("preserves successful audited output when an after observer fails", async () => {
    const app = await setup(entry, "after");
    try {
      await app.run(["--strict-stream"]);
      expect(app.stdout()).toBe('{"result":"chunk"}\n');
      expect(app.stderr()).not.toContain("private-after-cause");
      expect(app.exit).not.toHaveBeenCalled();
      expect(app.audit()).toMatchObject([{ status: "success", exit_code: 0 }]);
    } finally { app.close(); }
  });

  it.skipIf(!hasCompletion)("does not apply a host's zero exit code to a strict failure", async () => {
    const app = await setup(entry, "validation", { SCHEMA_VALIDATION_ERROR: 0 });
    try {
      await app.run(["--strict-stream"]);
      expect(app.exit).toHaveBeenCalledWith(45);
      expect(app.audit()).toMatchObject([{ status: "error", exit_code: 45 }]);
    } finally { app.close(); }
  });

  it("rejects sandbox delegation without starting any invocation", async () => {
    const app = await setup(entry);
    try {
      await app.run(["--sandbox", "--strict-stream"]);
      expect(app.stdout()).toBe("");
      expect(app.stderr()).toContain("--sandbox");
      expect(app.exit).toHaveBeenCalledWith(2);
      expect(app.counts()).toEqual({ calls: 0, streams: 0 });
    } finally { app.close(); }
  });
});

it("keeps a generated strictStream field independent of the CLI switch", async () => {
  const inputSchema = { type: "object", properties: { strictStream: { type: "string" } } };
  const ordinary = await setup("generated", null, undefined, inputSchema);
  try {
    await ordinary.run(["--strictStream", "business"]);
    expect(ordinary.exit).not.toHaveBeenCalled();
    expect(ordinary.counts()).toEqual({ calls: 1, streams: 0 });
  } finally {
    ordinary.close();
  }
  const strict = await setup("generated", null, undefined, inputSchema);
  try {
    await strict.run(["--strict-stream"]);
    expect(strict.exit).not.toHaveBeenCalled();
    expect(strict.counts()).toEqual({ calls: 0, streams: 1 });
  } finally {
    strict.close();
  }
});

it("keeps the legacy stream completion and audit behavior", async () => {
  const app = await setup("generated", "after");
  try {
    await app.run(["--stream"]);
    expect(app.stdout()).toBe('{"result":"chunk"}\n');
    expect(app.exit).not.toHaveBeenCalled();
    expect(app.audit()).toMatchObject([{ status: "success", exit_code: 0 }]);
    expect(app.counts()).toEqual({ calls: 0, streams: 1 });
  } finally { app.close(); }
});

it.skipIf(process.platform === "win32").each([false, true])(
  "real SIGINT waits for Core audit settlement with acknowledgement %s",
  async (acknowledged) => {
    const cliEntry = new URL("../../src/cli/index.ts", import.meta.url).href;
    const packageRoot = fileURLToPath(new URL("../..", import.meta.url));
    const fixture = `
      import { setTimeout } from "node:timers/promises";
      import { AllowAllAuthorizer, Executor, Registry } from "apcore-js";
      const [entry, ack] = process.argv.slice(1);
      const { buildModuleCommand } = await import(entry);
      const moduleId = "test.interrupt";
      const registry = new Registry();
      await registry.register(moduleId, {
        description: "Wait for cancellation",
        inputSchema: { type: "object" },
        outputSchema: { type: "object" },
        async execute(_inputs, context) {
          process.send("entered");
          await setTimeout(30000, null, { signal: context.signal });
          return {};
        },
      });
      const executor = new Executor({
        registry, governed: true, authorizer: new AllowAllAuthorizer(),
        auditSink: {
          async record(record) {
            if (record.phase === "intent") return { acknowledged: true };
            await setTimeout(15);
            process.send("settled");
            return { acknowledged: ack === "true" };
          },
        },
      });
      const cmd = buildModuleCommand(registry.getDefinition(moduleId), executor,
        undefined, undefined, undefined, { exit: code => { process.exitCode = code; } });
      await cmd.parseAsync(["--format", "json"], { from: "user" });
      process.disconnect();
    `;
    const child = spawn(
      process.execPath,
      stdioNodeArgs("--input-type=module", "-e", fixture, cliEntry, String(acknowledged)),
      { cwd: packageRoot, stdio: ["ignore", "pipe", "pipe", "ipc"], timeout: 5_000 },
    );
    let stderr = "";
    let stdout = "";
    const messages: unknown[] = [];
    child.stdout.setEncoding("utf8").on("data", chunk => { stdout += chunk; });
    child.stderr.setEncoding("utf8").on("data", chunk => { stderr += chunk; });
    child.on("message", message => {
      messages.push(message);
      if (message === "entered") child.kill("SIGINT");
    });
    const [code, terminatingSignal] = await once(child, "close");
    expect(terminatingSignal).toBeNull();
    expect(code, stderr).toBe(130);
    expect(messages).toEqual(["entered", "settled"]);
    expect(stdout).toBe("");
    expect(JSON.parse(stderr).recovery).toMatchObject({
      error_code: acknowledged ? "EXECUTION_CANCELLED" : "AUDIT_POST_COMMIT_FAILED",
      audit_status: acknowledged ? "recorded" : "post_commit_failed",
      execution_state: "unknown", executed: null, module_outcome: "cancelled", retryable: false,
    });
  }, 10_000,
);

// Windows pipe teardown does not reliably surface EPIPE to the child process.
it.skipIf(!hasCompletion || process.platform === "win32")("closes a strict stream and records one failed audit when its pipe closes", async () => {
  const directory = mkdtempSync(join(tmpdir(), "apcore-cli-closed-pipe-"));
  const audit = join(directory, "audit.jsonl");
  const closed = join(directory, "producer-closed");
  const cliEntry = new URL("../../src/cli/index.ts", import.meta.url).href;
  const packageRoot = fileURLToPath(new URL("../..", import.meta.url));
  try {
    const fixture = `
      import { writeFileSync } from "node:fs";
      import { AllowAllAuthorizer, Executor, InMemoryAuditSink, Registry, STREAMING_MARKER, createAnnotations } from "apcore-js";
      const [entry, audit, closed] = process.argv.slice(1);
      const { AuditLogger, buildModuleCommand, setAuditLogger } = await import(entry);
      const moduleId = "test.pipe";
      const registry = new Registry();
      await registry.register(moduleId, {
        description: "Write a provisional result",
        annotations: createAnnotations({ streaming: true }),
        [STREAMING_MARKER]: true,
        inputSchema: { type: "object" },
        outputSchema: { type: "object" },
        execute() { return {}; },
        async *stream() {
          try { yield { result: "provisional" }; }
          finally { writeFileSync(closed, "closed"); }
        },
      });
      setAuditLogger(new AuditLogger(audit));
      const cmd = buildModuleCommand(registry.getDefinition(moduleId), Executor.fromRegistry(registry, { authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() }),
        undefined, undefined, undefined, { exit: code => { process.exitCode = code; } });
      await cmd.parseAsync(["--strict-stream"], { from: "user" });
    `;
    const child = spawn(process.execPath, stdioNodeArgs("--input-type=module", "-e", fixture, cliEntry, audit, closed), {
      cwd: packageRoot,
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 5_000,
    });
    child.stdout.destroy();
    let stderr = "";
    child.stderr.setEncoding("utf8").on("data", chunk => { stderr += chunk; });
    const [code, signal] = await once(child, "close");
    expect(signal).toBeNull();
    expect(code).toBe(1);
    expect(stderr).not.toContain("Unhandled 'error' event");
    expect(JSON.parse(stderr)).toMatchObject({ error: true, exit_code: 1 });
    expect(readFileSync(closed, "utf8")).toBe("closed");
    const entries = readFileSync(audit, "utf8").trim().split("\n").map(line => JSON.parse(line));
    expect(entries).toMatchObject([{ module_id: "test.pipe", status: "error", exit_code: 1 }]);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}, 10_000);
