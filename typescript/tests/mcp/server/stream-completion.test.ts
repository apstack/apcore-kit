import { compileExecutorSettings } from 'apcore-kit/config';
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import * as core from "apcore-js";
import { Config } from "../../../src/config/index.js";
import { cp, mkdir, mkdtemp, realpath, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { expect, it } from "vitest";
import { reportProgress } from "../../../src/mcp/helpers.js";
import { MCPServerFactory } from "../../../src/mcp/server/factory.js";
import { AsyncTaskBridge, META_TOOL_NAMES } from "../../../src/mcp/server/async-task-bridge.js";
import { ExecutionRouter } from "../../../src/mcp/server/router.js";
import { AsyncTaskManager } from "../../../src/runtime/index.js";

const moduleId = "test.completion";
const hasCompletion = "streamWithCompletion" in core.Executor.prototype;
const redacted = "***REDACTED***";

async function connect(
  fail: "validation" | "after" | null = null,
  declaresStreaming = true,
  sdk = core,
  throughFacade = false,
) {
  let calls = 0;
  let streams = 0;
  const registry = new sdk.Registry();
  const outputSchema = {
    type: "object",
    properties: { secret: { type: "string", "x-sensitive": true } },
    ...(fail === "validation" ? { required: ["absent"] } : {}),
  };
  await registry.register(moduleId, {
    description: "Distinguish ordinary invocation and canonical streaming",
    annotations: sdk.createAnnotations({ streaming: declaresStreaming }),
    [sdk.STREAMING_MARKER]: true,
    inputSchema: { type: "object" },
    outputSchema,
    execute: () => { calls++; return { atomic: true, absent: true }; },
    async *stream() {
      streams++;
      yield { group: { detail: { left: true } }, items: [1], secret: "wire-secret" };
      yield { group: { detail: { right: true } }, items: [2] };
    },
  } as never);
  const config = new Config({ stream: { max_merge_depth: 1 } });
  const configuredExecutor = new sdk.Executor({
    registry,
    settings: compileExecutorSettings(config),
    authorizer: new sdk.AllowAllAuthorizer(),
    auditSink: new sdk.InMemoryAuditSink(),
  });
  const executor = throughFacade ? new sdk.APCore({ executor: configuredExecutor }) : configuredExecutor;
  if (fail === "after") executor.addOutcomeObserver({ observe() { throw new Error("private-after-cause"); } });
  const target = await connectClient(registry, executor, outputSchema);
  return { ...target, counts: () => ({ calls, streams }) };
}

async function connectClient(
  registry: core.Registry,
  executor: core.Executor | core.APCore,
  outputSchema: Record<string, unknown>,
  asyncTaskBridge?: AsyncTaskBridge,
) {
  const factory = new MCPServerFactory();
  const server = factory.createServer();
  const router = new ExecutionRouter(executor as never, { outputSchemaMap: { [moduleId]: outputSchema }, asyncTaskBridge });
  factory.registerHandlers(server, factory.buildTools(registry as never), router, { asyncTaskBridge });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: "wire-completion", version: "1" });
  await server.connect(serverTransport);
  await client.connect(clientTransport);
  return {
    client,
    async close() { await client.close(); await server.close(); },
  };
}

it.each([
  [false, "fail_closed", "intent", "reservation_failed", "ok"],
  [true, "fail_closed", "intent", "reservation_failed", "ok"],
  [true, "fail_closed", "outcome", "post_commit_failed", "ok"],
  [true, "fail_closed", "outcome", "post_commit_failed", "error"],
  [true, "fail_closed", "outcome", "post_commit_failed", "cancelled"],
  [false, "fail_open", "intent", "dropped_fail_open", "ok"],
  [true, "fail_open", "outcome", "dropped_fail_open", "ok"],
] as const)("projects governed audit status for streaming=%s policy=%s phase=%s status=%s outcome=%s", async (streaming, auditFailurePolicy, phase, auditStatus, moduleOutcome) => {
  const registry = new core.Registry();
  const outputSchema = { type: "object", properties: { value: { type: "string" } } };
  await registry.register(moduleId, {
    description: "Audited tool",
    inputSchema: { type: "object" },
    outputSchema,
    execute: () => ({ value: "kept" }),
    ...(streaming ? {
      [core.STREAMING_MARKER]: true,
      async *stream(_inputs: unknown, context: core.Context) {
        if (moduleOutcome === "error") throw new core.ModuleError("MODULE_EXECUTE_ERROR", "failed before first chunk");
        if (moduleOutcome === "cancelled") {
          context.cancelToken?.cancel();
          context.cancelToken?.check();
        }
        yield { value: "kept" };
      },
    } : {}),
  } as never);
  const executor = new core.Executor({
    registry, governed: true, authorizer: new core.AllowAllAuthorizer(), auditFailurePolicy,
    auditSink: { record: (record) => ({ acknowledged: record.phase !== phase, recordId: record.auditId }) },
  });
  const target = await connectClient(registry, executor, outputSchema);
  try {
    const response = await target.client.callTool({ name: moduleId, arguments: {}, _meta: {
      apcore: { idempotency_key: "audit-fixture" },
    } });
    const failed = auditFailurePolicy === "fail_closed";
    const metadata = response._meta?.apcore as Record<string, unknown> | undefined;
    const audit = metadata?.[failed ? "recovery" : "audit_diagnostic"];
    expect(response.isError === true).toBe(failed);
    const state = auditStatus === "reservation_failed" ? "not_executed" : moduleOutcome === "cancelled" ? "unknown" : "executed";
    expect(audit).toMatchObject({
      audit_status: auditStatus, execution_state: state, module_outcome: auditStatus === "reservation_failed" ? "unknown" : moduleOutcome,
      executed: state === "unknown" ? null : state === "executed", retryable: false, idempotency_key: "audit-fixture",
      audit_id: expect.any(String), attempt_id: expect.any(String), trace_id: expect.any(String),
    });
    if (!failed) expect(response.structuredContent).toEqual({ value: "kept" });
    else expect(audit).toHaveProperty("error_code", phase === "intent" ? "AUDIT_RESERVATION_FAILED" : "AUDIT_POST_COMMIT_FAILED");
  } finally {
    await target.close();
  }
});

it.each([
  ["fail_closed", "failed"],
  ["fail_open", "completed"],
  ["fail_closed", "cancelled"],
] as const)("reports a background task's %s audit outcome when polled in %s state", async (auditFailurePolicy, taskState) => {
  const registry = new core.Registry();
  const outputSchema = { type: "object", properties: { value: { type: "string" } } };
  await registry.register(moduleId, {
    description: "Run an audited background tool",
    inputSchema: { type: "object" }, outputSchema,
    execute(_inputs: unknown, context: core.Context) {
      if (taskState === "cancelled") {
        context.cancelToken?.cancel();
        context.cancelToken?.check();
      }
      return { value: "retained" };
    },
  } as never);
  const executor = new core.Executor({
    registry, governed: true, authorizer: new core.AllowAllAuthorizer(), auditFailurePolicy,
    auditSink: { record: (record) => ({ acknowledged: record.phase === "intent", recordId: record.auditId }) },
  });
  const manager = new AsyncTaskManager(executor);
  const client = await connectClient(registry, executor, outputSchema, new AsyncTaskBridge(manager));
  try {
    const submitted = await client.client.callTool({
      name: META_TOOL_NAMES.SUBMIT, arguments: { module_id: moduleId, arguments: {} },
      _meta: { apcore: { idempotency_key: "task-audit-fixture" } },
    });
    const { task_id } = JSON.parse((submitted.content as { text: string }[])[0]!.text);
    const closed = auditFailurePolicy === "fail_closed";
    await expect.poll(async () => (await manager.getStatus(task_id))?.status).toBe(taskState);
    const response = await client.client.callTool({ name: META_TOOL_NAMES.STATUS, arguments: { task_id } });
    const status = JSON.parse((response.content as { text: string }[])[0]!.text);
    const meta = response._meta?.apcore as Record<string, unknown>;
    expect(meta[closed ? "recovery" : "audit_diagnostic"]).toMatchObject({
      audit_status: closed ? "post_commit_failed" : "dropped_fail_open", execution_state: taskState === "cancelled" ? "unknown" : "executed",
      idempotency_key: "task-audit-fixture", retryable: false,
    });
    if (!closed) expect(status.result).toEqual({ value: "retained" });
  } finally {
    await client.close();
    await manager.shutdown();
  }
});

it.each([false, true])("preserves unary output when progress is requested (facade: %s)", async (throughFacade) => {
  const registry = new core.Registry();
  const outputSchema = {
    type: "object",
    properties: { message: { type: "string" } },
    required: ["message"],
  };
  let calls = 0;
  await registry.register(moduleId, {
    description: "Return a result and report progress independently",
    inputSchema: { type: "object" },
    outputSchema,
    async execute(_inputs: Record<string, unknown>, context: core.Context) {
      calls++;
      await reportProgress(context, 1, 2, "running");
      return { message: "from module" };
    },
  } as never);
  const executor = throughFacade
    ? new core.APCore({
        registry,
        authorizer: new core.AllowAllAuthorizer(),
        auditSink: new core.InMemoryAuditSink(),
      })
    : new core.Executor({ registry, authorizer: new core.AllowAllAuthorizer(), auditSink: new core.InMemoryAuditSink() });
  executor.addOutcomeObserver({ observe() { /* read-only observer cannot rewrite module output */ } });
  const target = await connectClient(registry, executor, outputSchema);
  const progress: unknown[] = [];
  try {
    const args = { name: moduleId, arguments: {} };
    const ordinary = await target.client.callTool(args);
    const subscribed = await target.client.callTool(args, undefined, {
      onprogress: ({ message }) => { progress.push(message); },
    });
    expect(ordinary.structuredContent).toEqual({ message: "from module" });
    expect(subscribed.structuredContent).toEqual(ordinary.structuredContent);
    expect(progress).toEqual(["running"]);
    expect(calls).toBe(2);
  } finally {
    await target.close();
  }
});

it.each([false, true])("uses an independent Core package (facade: %s)", { timeout: 20_000 }, async (throughFacade) => {
  const localCore = process.env.APCORE_JS_LOCAL_DIR;
  const entry = await realpath(localCore
    ? join(localCore, "dist", "index.js")
    : fileURLToPath(import.meta.resolve("apcore-js")));
  const source = dirname(dirname(entry));
  const copy = await mkdtemp(join(tmpdir(), "apcore-mcp-core-copy-"));
  try {
    const packageRoot = join(copy, "node_modules", "apcore-js");
    await mkdir(packageRoot, { recursive: true });
    await cp(join(source, "dist"), join(packageRoot, "dist"), { recursive: true });
    await cp(join(source, "package.json"), join(packageRoot, "package.json"));
    await symlink(localCore ? join(source, "node_modules") : dirname(source), join(packageRoot, "node_modules"), "junction");
    const sdk: typeof core = await import(/* @vite-ignore */ pathToFileURL(join(packageRoot, "dist", "index.js")).href);
    expect(sdk.Executor).not.toBe(core.Executor);
    expect(sdk.APCore).not.toBe(core.APCore);
    const notifications: unknown[] = [];
    const target = await connect(hasCompletion ? null : "after", false, sdk, throughFacade);
    try {
      const result = await target.client.callTool({ name: moduleId, arguments: {} }, undefined, hasCompletion ? undefined : {
        onprogress: ({ message }) => { notifications.push(message); },
      });
      if (hasCompletion) {
        expect(result.isError).not.toBe(true);
        expect(result.structuredContent).toEqual({ group: { detail: { right: true } }, items: [2], secret: redacted });
        expect(target.counts()).toEqual({ calls: 0, streams: 1 });
      } else {
        expect(result.isError).toBe(true);
        expect(result.structuredContent).toBeUndefined();
        expect(target.counts()).toEqual({ calls: 1, streams: 0 });
        expect(notifications).toEqual([]);
      }
    } finally {
      await target.close();
    }
  } finally {
    await rm(copy, { recursive: true, force: true });
  }
});

it.each([false, true])("uses the capability before executing a tool (progress requested: %s)", async (withProgress) => {
  const target = await connect();
  const notifications: unknown[] = [];
  try {
    const result = await target.client.callTool({ name: moduleId, arguments: {} }, undefined, withProgress ? {
      onprogress: ({ message }) => { notifications.push(JSON.parse(message ?? "null")); },
    } : undefined);
    expect(result.isError).not.toBe(true);
    if (hasCompletion) {
      expect(result.structuredContent).toEqual({ group: { detail: { right: true } }, items: [2], secret: redacted });
      expect(target.counts()).toEqual({ calls: 0, streams: 1 });
      expect(notifications).toEqual(withProgress ? [
        { group: { detail: { left: true } }, items: [1], secret: redacted },
        { group: { detail: { right: true } }, items: [2] },
      ] : []);
    } else {
      expect(result.structuredContent).toEqual({ atomic: true, absent: true });
      expect(target.counts()).toEqual({ calls: 1, streams: 0 });
      expect(notifications).toEqual([]);
    }
  } finally {
    await target.close();
  }
});

it.skipIf(!hasCompletion)("runs marked native streams without annotations or a progress token", async () => {
  const target = await connect(null, false);
  try {
    const result = await target.client.callTool({ name: moduleId, arguments: {} });
    expect(result.structuredContent).toMatchObject({ items: [2] });
    expect(target.counts()).toEqual({ calls: 0, streams: 1 });
  } finally {
    await target.close();
  }
});

it.skipIf(!hasCompletion).each(["validation", "after"] as const)("settles success or failure after provisional progress (%s)", async (failure) => {
  const target = await connect(failure);
  const notifications: unknown[] = [];
  try {
    const result = await target.client.callTool({ name: moduleId, arguments: {} }, undefined, {
      onprogress: ({ message }) => { notifications.push(JSON.parse(message ?? "null")); },
    });
    if (failure === "validation") {
      expect(result.isError).toBe(true);
      expect(result.structuredContent).toBeUndefined();
    } else {
      expect(result.isError).not.toBe(true);
      expect(result.structuredContent).toMatchObject({ items: [2], secret: redacted });
    }
    expect(notifications).toHaveLength(2);
    expect(JSON.stringify(result)).not.toMatch(/wire-secret|private-after-cause/);
    expect(target.counts()).toEqual({ calls: 0, streams: 1 });
  } finally {
    await target.close();
  }
});
