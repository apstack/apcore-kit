import { describe, it, expect, vi, beforeEach } from "vitest";
import { AllowAllAuthorizer, Executor, ModuleError, InMemoryAuditSink, Registry as CoreRegistry } from "apcore-js";
import { Type } from "@sinclair/typebox";
import request from "supertest";
import { once } from "node:events";
import { TaskState, type Task } from "@a2a-js/sdk";
import { InMemoryTaskStore, type ServerCallContext } from "@a2a-js/sdk/server";
import { A2AServerFactory, createLocalA2AServer } from "../../../src/a2a/server/factory.js";
import type { Registry } from "../../../src/a2a/adapters/agent-card.js";

function makeRegistry(): Registry {
  const modules: Record<string, unknown> = {
    "echo": {
      module_id: "echo",
      description: "Echo module",
      input_schema: { type: "object" },
    },
  };
  return {
    list: () => Object.keys(modules),
    getDefinition: (id: string) => (modules[id] as any) ?? null,
    register: vi.fn((id: string, desc: unknown) => {
      modules[id] = desc;
    }),
  };
}

function makeExecutor() {
  return {
    callAsync: vi.fn().mockResolvedValue({ result: "ok" }),
  };
}

const baseOpts = {
  name: "TestAgent",
  description: "A test agent",
  version: "1.0.0",
  url: "http://localhost:3000",
};

describe("A2AServerFactory", () => {
  it("rejects unbound executors before assembling a remote transport", async () => {
    await expect(new A2AServerFactory().create(makeRegistry(), makeExecutor() as never, baseOpts))
      .rejects.toThrow("remote-governance-ready BoundEntry");
  });

  it.each([
    ["fail_closed", "intent", "TASK_STATE_FAILED", "reservation_failed"],
    ["fail_closed", "outcome", "TASK_STATE_FAILED", "post_commit_failed"],
    ["fail_open", "outcome", "TASK_STATE_COMPLETED", "dropped_fail_open"],
    ["fail_open", "intent", "TASK_STATE_COMPLETED", "dropped_fail_open"],
    ["fail_closed", "outcome", "TASK_STATE_CANCELED", "post_commit_failed"],
  ] as const)("persists audit data under %s when %s fails and the task ends %s", async (policy, phase, state, status) => {
    const registry = new CoreRegistry();
    registry.register("test.audit", {
      description: "Audited task",
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ value: Type.String() }),
      execute(_input, context) {
        if (state === "TASK_STATE_CANCELED") context.cancelToken?.cancel();
        return { value: "kept" };
      },
    });
    const core = new Executor({
      registry, governed: true, authorizer: new AllowAllAuthorizer(), auditFailurePolicy: policy,
      auditSink: { record: (record) => ({ acknowledged: record.phase !== phase, recordId: record.auditId }) },
    });
    // Exercise both the ordinary call and the Core-backed stream fallback.
    const executor = phase === "intent" ? { isGoverned: true, callAsync: core.callAsync.bind(core) } : core;
    const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as unknown as Registry, executor, baseOpts);
    const sent = await request(app).post("/").set("A2A-Version", "1.0").send({
      jsonrpc: "2.0", id: 1, method: "SendMessage",
      params: { message: {
        messageId: "audit-send", role: "ROLE_USER", parts: [{ data: {} }],
        metadata: { skillId: "test.audit", idempotency_key: "test-key" },
      } },
    });
    const task = sent.body.result?.task;
    expect(task?.status.state, JSON.stringify(sent.body)).toBe(state);
    const loaded = await request(app).post("/").set("A2A-Version", "1.0").send({
      jsonrpc: "2.0", id: 2, method: "GetTask", params: { id: task.id },
    });
    const done = state === "TASK_STATE_COMPLETED";
    const metadataKey = done ? "audit_diagnostic" : "recovery";
    const audit = loaded.body.result.metadata.apcore[metadataKey];
    expect(task.metadata.apcore[metadataKey]).toEqual(audit);
    expect(audit).toMatchObject({
      audit_id: expect.any(String), attempt_id: expect.any(String), trace_id: expect.any(String),
      audit_status: status, idempotency_key: "test-key", retryable: false,
    });
    if (done) {
      expect(audit).toMatchObject({ execution_state: "executed", executed: true, module_outcome: "ok" });
      expect(JSON.stringify(loaded.body.result.artifacts)).toContain("kept");
    } else {
      expect(audit.error_code).toBe(phase === "intent" ? "AUDIT_RESERVATION_FAILED" : "AUDIT_POST_COMMIT_FAILED");
    }
    if (state === "TASK_STATE_CANCELED") {
      expect(audit).toMatchObject({ execution_state: "unknown", executed: null, module_outcome: "cancelled" });
    }
  });

  it("carries structured audit data through an actual JSON-RPC error response", async () => {
    const data = {
      audit_id: "audit-1", attempt_id: "att-1", trace_id: "trace-1", idempotency_key: null,
      execution_state: "executed", executed: true, audit_status: "post_commit_failed",
      module_outcome: "ok", module_error_code: null, retryable: false,
    };
    class FailingStore extends InMemoryTaskStore {
      override async load(): Promise<Task | undefined> {
        throw new ModuleError("AUDIT_POST_COMMIT_FAILED", "private message", { ...data, credential: "private" });
      }
    }
    const { app } = await createLocalA2AServer(new A2AServerFactory(), makeRegistry(), makeExecutor(), {
      ...baseOpts, taskStore: new FailingStore(),
    });
    const response = await request(app).post("/").set("A2A-Version", "1.0").send({
      jsonrpc: "2.0", id: 3, method: "GetTask", params: { id: "test" },
    });
    expect(response.body.error).toEqual({
      code: -32603, message: "Invocation audit failed", data: { ...data, error_code: "AUDIT_POST_COMMIT_FAILED" },
    });

    class FailingArtifactStore extends InMemoryTaskStore {
      override async save(task: Task, context: ServerCallContext): Promise<void> {
        if (task.artifacts?.length) {
          throw new ModuleError("AUDIT_POST_COMMIT_FAILED", "private message", { ...data, credential: "private" });
        }
        return super.save(task, context);
      }
    }
    const streaming = await createLocalA2AServer(new A2AServerFactory(), makeRegistry(), makeExecutor(), {
      ...baseOpts, taskStore: new FailingArtifactStore(),
    });
    const stream = await request(streaming.app).post("/").set("A2A-Version", "1.0").send({
      jsonrpc: "2.0", id: 4, method: "SendStreamingMessage",
      params: { message: {
        messageId: "stream-rpc-error", role: "ROLE_USER", parts: [{ data: {} }], metadata: { skillId: "echo" },
      } },
    });
    const errorLine = stream.text.match(/event: error\ndata: (.+)/)?.[1];
    expect(errorLine, stream.text).toBeDefined();
    const envelope = JSON.parse(errorLine!);
    expect(envelope.id).toBe(4);
    expect(envelope.error).toEqual(response.body.error);
  });

  it("waits for a client cancellation's audit outcome before returning the canceled task", async () => {
    let notifyStarted!: () => void;
    const started = new Promise<void>((resolve) => { notifyStarted = resolve; });
    let notifyAudit!: () => void;
    const auditStarted = new Promise<void>((resolve) => { notifyAudit = resolve; });
    let releaseAudit!: () => void;
    const auditReleased = new Promise<void>((resolve) => { releaseAudit = resolve; });
    const registry = new CoreRegistry();
    registry.register("test.cancel.audit", {
      description: "Cancellable audited task",
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      async execute(_input, context) {
        notifyStarted();
        await new Promise<void>((resolve) => context.cancelToken?.signal.addEventListener("abort", () => resolve(), { once: true }));
        context.cancelToken?.check();
        return {};
      },
    });
    const core = new Executor({
      registry, governed: true, authorizer: new AllowAllAuthorizer(), auditSink: {
        async record(record) {
          if (record.phase === "intent") return { acknowledged: true, recordId: record.auditId };
          notifyAudit();
          await auditReleased;
          return { acknowledged: false, recordId: record.auditId };
        },
      },
    });
    const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as unknown as Registry, {
      isGoverned: true, callAsync: core.callAsync.bind(core),
    }, { ...baseOpts, executionTimeout: 2 });
    const rpc = (method: string, params: object) => request(app).post("/").set("A2A-Version", "1.0")
      .send({ jsonrpc: "2.0", id: 10, method, params });
    const sent = await rpc("SendMessage", {
      configuration: { returnImmediately: true },
      message: {
        messageId: "audit-cancel", role: "ROLE_USER", parts: [{ data: {} }],
        metadata: { skillId: "test.cancel.audit" },
      },
    });
    const id = sent.body.result.task.id;
    await started;
    let returned = false;
    const cancellation = rpc("CancelTask", { id }).then((response) => { returned = true; return response; });
    try {
      await auditStarted;
      expect(returned).toBe(false);
    } finally {
      releaseAudit();
    }
    const canceled = (await cancellation).body.result;
    const recovery = canceled.metadata.apcore.recovery;
    expect(canceled.status.state).toBe("TASK_STATE_CANCELED");
    expect(recovery).toMatchObject({
      error_code: "AUDIT_POST_COMMIT_FAILED", audit_status: "post_commit_failed",
      execution_state: "unknown", executed: null, module_outcome: "cancelled", retryable: false,
    });
    const loaded = (await rpc("GetTask", { id })).body.result;
    expect(loaded.metadata.apcore.recovery).toEqual(recovery);
  });

  it.each(["unary", "stream"] as const)("retains audit recovery after a governed %s deadline", async (mode) => {
    const registry = new CoreRegistry();
    registry.register("test.timeout.audit", {
      description: "Audited task that exceeds its deadline",
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      execute: () => new Promise(() => {}),
    });
    const core = new Executor({
      registry, governed: true, authorizer: new AllowAllAuthorizer(), auditSink: {
        async record(record) {
          if (record.phase === "intent") return { acknowledged: true, recordId: record.auditId };
          await new Promise((resolve) => setTimeout(resolve, 25));
          return { acknowledged: false, recordId: record.auditId };
        },
      },
    });
    const backend = mode === "stream" ? core : { isGoverned: true, callAsync: core.callAsync.bind(core) };
    const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as unknown as Registry, backend, {
      ...baseOpts, executionTimeout: 0.15,
    });
    const response = await request(app).post("/").set("A2A-Version", "1.0").send({
      jsonrpc: "2.0", id: 1, method: "SendMessage",
      params: { message: {
        messageId: "audit-timeout", role: "ROLE_USER", parts: [{ data: {} }],
        metadata: { skillId: "test.timeout.audit" },
      } },
    });
    const task = response.body.result.task;
    expect(task.status.state).toBe("TASK_STATE_FAILED");
    expect(task.metadata.apcore.recovery).toMatchObject({
      error_code: "AUDIT_POST_COMMIT_FAILED", module_error_code: "MODULE_TIMEOUT",
      audit_status: "post_commit_failed", execution_state: "unknown", executed: null, retryable: false,
    });
  });

  describe("create", () => {
    it("returns Express app and AgentCard", async () => {
      const factory = new A2AServerFactory();
      const { app, agentCard } = await createLocalA2AServer(factory,
        makeRegistry(),
        makeExecutor(),
        baseOpts,
      );

      expect(app).toBeDefined();
      expect(agentCard.name).toBe("TestAgent");
      expect(agentCard.version).toBe("1.0.0");
      expect(agentCard.skills).toHaveLength(1);
    });
  });

  it("persists a real APCore stream timeout and exposes it via GetTask", async () => {
    let release!: () => void;
    const stalled = new Promise<void>((resume) => { release = resume; });
    const registry = new CoreRegistry();
    registry.register("test.stall", {
      description: "Yields an artifact then stalls",
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ value: Type.String() }),
      execute() { throw new Error("native stream must run"); },
      async *stream() {
        yield { value: "partial" };
        await stalled;
        yield { value: "late" };
      },
    });
    expect(registry.list()).toContain("test.stall");
    const { app } = await createLocalA2AServer(new A2AServerFactory(),
      registry as unknown as Registry,
      new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() }),
      { ...baseOpts, executionTimeout: 0.1 },
    );
    try {
      const streamed = await request(app).post("/").set("A2A-Version", "1.0").send({
        jsonrpc: "2.0", id: 1, method: "SendStreamingMessage",
        params: { message: {
          messageId: "stall", role: "ROLE_USER", parts: [{ data: {} }], metadata: { skillId: "test.stall" },
        } },
      }).timeout({ deadline: 2000 });
      expect(streamed.status).toBe(200);
      const frames = streamed.text.split("\n").filter((line: string) => line.startsWith("data:"))
        .map((line: string) => JSON.parse(line.slice(5)).result);
      const artifacts = frames.flatMap((frame) => frame.artifactUpdate ? [frame.artifactUpdate] : []);
      expect(artifacts).toHaveLength(1);
      expect(artifacts[0].lastChunk ?? false).toBe(false);
      const statuses = frames.flatMap((frame) => frame.statusUpdate ? [frame.statusUpdate] : []);
      expect(statuses.map((update) => update.status.state)).toEqual(["TASK_STATE_FAILED"]);
      const terminal = statuses[0];
      expect(terminal.status.message.parts[0].text).toBe("Execution timed out");
      const queried = await request(app).post("/").set("A2A-Version", "1.0").send({
        jsonrpc: "2.0", id: 2, method: "GetTask", params: { id: terminal.taskId },
      });
      expect(queried.body.result.status).toEqual(terminal.status);
    } finally {
      release();
    }
  });

  it.each([false, true])("rejects cancellation during a terminal write (store rejects: %s)", async (writeFails) => {
    const enteredWrite = Promise.withResolvers<string>();
    const releaseWrite = Promise.withResolvers<void>();
    const releaseExecutor = Promise.withResolvers<void>();
    const observedTerminalStates: TaskState[] = [];
    class DelayedTaskStore extends InMemoryTaskStore {
      override async save(task: Task, context: ServerCallContext): Promise<void> {
        if (task.status?.state === TaskState.TASK_STATE_FAILED) {
          enteredWrite.resolve(task.id);
          await releaseWrite.promise;
          if (writeFails) throw new Error("Store could not commit the terminal write");
        }
        if (task.status?.state !== undefined && task.status.state !== TaskState.TASK_STATE_SUBMITTED) {
          observedTerminalStates.push(task.status.state);
        }
        await super.save(task, context);
      }
    }

    const taskStore = new DelayedTaskStore();
    const { app } = await createLocalA2AServer(new A2AServerFactory(), makeRegistry(), {
      async callAsync() {
        await releaseExecutor.promise;
        return { answer: "late" };
      },
    }, { ...baseOpts, taskStore, executionTimeout: 0.025 });
    const server = app.listen(0, "127.0.0.1");
    await once(server, "listening");
    const rpc = (method: string, params: unknown) => request(server).post("/")
      .set("A2A-Version", "1.0").send({ jsonrpc: "2.0", id: 1, method, params }).timeout({ deadline: 2_000 });
    const streamed = rpc("SendStreamingMessage", {
      message: { messageId: "delayed-store", role: "ROLE_USER", parts: [{ data: {} }], metadata: { skillId: "echo" } },
    }).then(response => response);
    try {
      const taskId = await Promise.race([
        enteredWrite.promise,
        streamed.then(() => { throw new Error("The stream ended before attempting its terminal write"); }),
      ]);
      const canceled = await rpc("CancelTask", { id: taskId });
      expect(canceled.body.result).toBeUndefined();
      expect(canceled.body.error?.message).toMatch(/not cancelable/i);
      expect(observedTerminalStates).toEqual([]);

      releaseWrite.resolve();
      if (writeFails) {
        await streamed.catch(() => undefined);
        const retry = await rpc("CancelTask", { id: taskId });
        expect(retry.body.result?.status?.state).toBe("TASK_STATE_CANCELED");
        expect(observedTerminalStates).toEqual([TaskState.TASK_STATE_CANCELED]);
        return;
      }

      const response = await streamed;
      const frames = response.text.split("\n").filter((line: string) => line.startsWith("data:"))
        .map((line: string) => JSON.parse(line.slice(5)).result);
      const states = frames.flatMap(frame => frame.statusUpdate ? [frame.statusUpdate.status.state] : []);
      expect(states).toEqual(["TASK_STATE_FAILED"]);
      expect((await rpc("GetTask", { id: taskId })).body.result.status.state).toBe("TASK_STATE_FAILED");
      expect(observedTerminalStates).toEqual([TaskState.TASK_STATE_FAILED]);
    } finally {
      releaseWrite.resolve();
      releaseExecutor.resolve();
      await streamed.catch(() => undefined);
      server.close();
    }
  });

  describe("agent card endpoint", () => {
    it("serves the A2A 1.0 primary endpoint /.well-known/agent-card.json", async () => {
      const factory = new A2AServerFactory();
      const { app } = await createLocalA2AServer(factory, makeRegistry(), makeExecutor(), baseOpts);

      const res = await request(app).get("/.well-known/agent-card.json");

      expect(res.status).toBe(200);
      expect(res.body.name).toBe("TestAgent");
      expect(res.body.version).toBe("1.0.0");
    });

    it("serves the A2A 0.3 alias /.well-known/agent.json", async () => {
      const factory = new A2AServerFactory();
      const { app } = await createLocalA2AServer(factory, makeRegistry(), makeExecutor(), baseOpts);

      const res = await request(app).get("/.well-known/agent.json");

      expect(res.status).toBe(200);
      expect(res.body.name).toBe("TestAgent");
    });
  });

  describe("health endpoint", () => {
    it("returns healthy status", async () => {
      const factory = new A2AServerFactory();
      const { app } = await createLocalA2AServer(factory, makeRegistry(), makeExecutor(), baseOpts);

      const res = await request(app).get("/health");

      expect(res.status).toBe(200);
      expect(res.body.status).toBe("healthy");
      expect(res.body.moduleCount).toBe(1);
      expect(res.body.version).toBe("1.0.0");
      expect(typeof res.body.uptimeSeconds).toBe("number");
    });
  });

  describe("metrics endpoint", () => {
    it("returns metrics when enabled", async () => {
      const factory = new A2AServerFactory();
      const { app } = await createLocalA2AServer(factory, makeRegistry(), makeExecutor(), {
        ...baseOpts,
        metrics: true,
      });

      const res = await request(app).get("/metrics");

      expect(res.status).toBe(200);
      expect(res.body.activeTasks).toBe(0);
      expect(res.body.completedTasks).toBe(0);
      expect(typeof res.body.uptimeSeconds).toBe("number");
    });

    it("returns 404 when metrics disabled", async () => {
      const factory = new A2AServerFactory();
      const { app } = await createLocalA2AServer(factory, makeRegistry(), makeExecutor(), baseOpts);

      const res = await request(app).get("/metrics");
      expect(res.status).toBe(404);
    });
  });

  describe("registerModule", () => {
    it("calls registry.register and invalidates cache", async () => {
      const factory = new A2AServerFactory();
      const registry = makeRegistry();
      await createLocalA2AServer(factory, registry, makeExecutor(), baseOpts);

      factory.registerModule("new-module", {
        module_id: "new-module",
        description: "New",
      });

      expect(registry.register).toHaveBeenCalledWith("new-module", {
        module_id: "new-module",
        description: "New",
      });
    });
  });
});
