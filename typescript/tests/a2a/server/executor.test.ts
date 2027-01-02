import { describe, it, expect, vi, beforeEach } from "vitest";
import { ApprovalPendingError, Context, ErrorCodes, ModuleError, StandardValidationError } from "apcore-js";
import { AgentCard, Message, Part, Role, TaskState } from "@a2a-js/sdk";
import { TaskNotCancelableError } from "@a2a-js/sdk/errors";
import { DefaultRequestHandler, InMemoryTaskStore, ServerCallContext } from "@a2a-js/sdk/server";
import type { ExecutionEventBus, AgentExecutionEvent, RequestContext } from "@a2a-js/sdk/server";
import { ApCoreAgentExecutor } from "../../../src/a2a/server/executor.js";
import { PartConverter } from "../../../src/a2a/adapters/parts.js";

import type { Registry } from "../../../src/a2a/adapters/agent-card.js";

/** Extract the text of a status message's first part (1.0 oneof shape). */
function statusText(data: { status?: { message?: { parts: Part[] } } }): string | undefined {
  const content = data.status?.message?.parts[0]?.content;
  return content?.$case === "text" ? content.value : undefined;
}

function makeContext(opts: {
  taskId?: string;
  contextId?: string;
  skillId?: string;
  parts?: Part[];
}) {
  return {
    taskId: opts.taskId ?? "task-1",
    contextId: opts.contextId ?? "ctx-1",
    userMessage: {
      messageId: "msg-1",
      role: "user" as const,
      parts: opts.parts ?? [Part.fromJSON({ text: '{"input":"hello"}' })],
      metadata: opts.skillId !== undefined ? { skillId: opts.skillId } : {},
    },
  };
}

function makeEventBus(): ExecutionEventBus & { events: unknown[] } {
  const events: unknown[] = [];
  return {
    events,
    publish: vi.fn((event: unknown) => events.push(event)),
    on: vi.fn().mockReturnThis(),
    off: vi.fn().mockReturnThis(),
    once: vi.fn().mockReturnThis(),
    removeAllListeners: vi.fn().mockReturnThis(),
    finished: vi.fn(),
  };
}

function makeRegistry(modules: string[]): Registry {
  return {
    list: () => modules,
    getDefinition: (id: string) =>
      modules.includes(id)
        ? { module_id: id, description: `Module ${id}`, input_schema: { type: "object" } }
        : null,
  };
}

function makeExecutor(result: Record<string, unknown> = { result: "ok" }) {
  return {
    callAsync: vi.fn().mockResolvedValue(result),
  };
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

describe("task terminal ownership through the A2A SDK", () => {
  const card = AgentCard.fromJSON({ capabilities: { streaming: true } });
  const context = new ServerCallContext();

  function message(contextId?: string): Message {
    return Message.fromJSON({
      messageId: "terminal-test",
      contextId,
      role: Role.ROLE_USER,
      metadata: { skillId: "test" },
      parts: [{ text: "Run the task" }],
    });
  }

  it.each(["unary", "stream"] as const)("persists an executor-originated %s cancellation", async (mode) => {
    const cancel = (coreContext: unknown): never => {
      (coreContext as Context).cancelToken?.cancel();
      throw new ModuleError(ErrorCodes.EXECUTION_CANCELLED, "Executor stopped");
    };
    const agent = new ApCoreAgentExecutor({
      executor: mode === "stream" ? {
        callAsync: vi.fn(),
        async *stream(_moduleId: string, _inputs: unknown, coreContext: unknown) {
          yield cancel(coreContext);
        },
      } : {
        async callAsync(_moduleId, _inputs, coreContext) { return cancel(coreContext); },
      },
      partConverter: new PartConverter(),
    });
    const handler = new DefaultRequestHandler(card, new InMemoryTaskStore(), agent);
    const states = [];
    let taskId = "";
    for await (const { payload } of handler.sendMessageStream({ message: message() }, context)) {
      if (payload?.$case === "task") taskId = payload.value.id;
      if (payload?.$case === "statusUpdate") states.push(payload.value.status?.state);
    }
    expect(states).toEqual([TaskState.TASK_STATE_CANCELED]);
    expect((await handler.getTask({ id: taskId }, context)).status?.state).toBe(TaskState.TASK_STATE_CANCELED);
  });

  it("preserves the timeout terminal state when cancellation races its publication", async () => {
    const result = deferred();
    let taskId = "";
    let cancellation: Promise<unknown> | undefined;
    const agent = new ApCoreAgentExecutor({
      executor: { async callAsync() { await result.promise; return {}; } },
      partConverter: new PartConverter(),
      executionTimeout: 0.03,
      onStateChange(_from, to) {
        if (to === "failed") cancellation = handler.cancelTask({ id: taskId }, context).catch(error => error);
      },
    });
    const handler = new DefaultRequestHandler(card, new InMemoryTaskStore(), agent);
    const states = [];
    try {
      for await (const { payload } of handler.sendMessageStream({ message: message() }, context)) {
        if (payload?.$case === "task") taskId = payload.value.id;
        if (payload?.$case === "statusUpdate") states.push(payload.value.status?.state);
      }
      expect(states).toEqual([TaskState.TASK_STATE_FAILED]);
      expect(await cancellation).toBeInstanceOf(TaskNotCancelableError);
      expect((await handler.getTask({ id: taskId }, context)).status?.state).toBe(TaskState.TASK_STATE_FAILED);
    } finally {
      result.resolve();
    }
  });
});

describe("ApCoreAgentExecutor", () => {
  let partConverter: PartConverter;

  beforeEach(() => {
    partConverter = new PartConverter();
  });

  describe("execute", () => {
    it("publishes artifact and completed on success", async () => {
      const executor = makeExecutor({ answer: 42 });
      const registry = makeRegistry(["my-skill"]);
      const agent = new ApCoreAgentExecutor({
        executor,
        partConverter,

        registry,
      });

      const context = makeContext({ skillId: "my-skill" });
      const bus = makeEventBus();

      await agent.execute(context as any, bus);

      // events[0] is the initial task creation event
      expect(bus.events).toHaveLength(3);
      const taskInit = bus.events[0] as AgentExecutionEvent;
      expect(taskInit.kind).toBe("task");
      expect((taskInit.data as { id: string }).id).toBe("task-1");

      const artifact = bus.events[1] as AgentExecutionEvent;
      expect(artifact.kind).toBe("artifactUpdate");
      expect((artifact.data as { taskId: string }).taskId).toBe("task-1");
      expect((artifact.data as { lastChunk: boolean }).lastChunk).toBe(true);

      const status = bus.events[2] as AgentExecutionEvent;
      expect(status.kind).toBe("statusUpdate");
      expect((status.data as { status: { state: TaskState } }).status.state).toBe(
        TaskState.TASK_STATE_COMPLETED,
      );
    });

    it("publishes failed when skillId is missing", async () => {
      const agent = new ApCoreAgentExecutor({
        executor: makeExecutor(),
        partConverter,

      });

      const context = makeContext({ skillId: undefined });
      // Remove metadata.skillId
      context.userMessage.metadata = {};
      const bus = makeEventBus();

      await agent.execute(context as any, bus);

      // events[0] is the initial task event, events[1] is the failed status
      expect(bus.events).toHaveLength(2);
      const event = (bus.events[1] as AgentExecutionEvent).data as { status: { state: TaskState } };
      expect(event.status.state).toBe(TaskState.TASK_STATE_FAILED);
      expect(statusText(event)).toContain("skillId");
    });

    it("publishes failed for unknown skill", async () => {
      const registry = makeRegistry(["other-skill"]);
      const agent = new ApCoreAgentExecutor({
        executor: makeExecutor(),
        partConverter,

        registry,
      });

      const bus = makeEventBus();
      await agent.execute(makeContext({ skillId: "missing-skill" }) as any, bus);

      const event = (bus.events[1] as AgentExecutionEvent).data as { status: { state: TaskState } };
      expect(event.status.state).toBe(TaskState.TASK_STATE_FAILED);
      expect(statusText(event)).toContain("Skill not found");
    });

    it("publishes failed on execution timeout", async () => {
      const executor = {
        callAsync: vi.fn().mockImplementation(
          () => new Promise((resolve) => setTimeout(resolve, 10000)),
        ),
      };
      const agent = new ApCoreAgentExecutor({
        executor,
        partConverter,
        // seconds (0.05s = 50ms); fires well before the 10s mock resolves
        executionTimeout: 0.05,
      });

      const bus = makeEventBus();
      await agent.execute(makeContext({ skillId: "test" }) as any, bus);

      const event = (bus.events[1] as AgentExecutionEvent).data as { status: { state: TaskState } };
      expect(event.status.state).toBe(TaskState.TASK_STATE_FAILED);
      expect(statusText(event)).toContain("timed out");
    });

    it.each([false, true])("finishes a stalled stream before iterator cleanup (partial=%s)", async (partial) => {
      const producer = deferred();
      const closing = deferred();
      const stalled = deferred();
      const cleanupWarning = vi.spyOn(console, "warn").mockImplementation(() => {});
      let cancellationSeen: boolean | undefined;
      const executor = {
        callAsync: vi.fn(),
        async *stream(_moduleId: string, _inputs: Record<string, unknown>, context: Context) {
          try {
            if (partial) yield { value: "partial" };
            stalled.resolve();
            await producer.promise;
            cancellationSeen = context.cancelToken?.isCancelled;
            yield { value: "late" };
          } finally {
            closing.resolve();
            throw new Error("generator cleanup failed");
          }
        },
      };
      const agent = new ApCoreAgentExecutor({ executor, partConverter, executionTimeout: 0.03 });
      const bus = makeEventBus();
      const execution = agent.execute(makeContext({ skillId: "test" }) as unknown as RequestContext, bus);
      try {
        await stalled.promise;
        await vi.waitFor(() => {
          expect((bus.events.at(-1) as AgentExecutionEvent).kind).toBe("statusUpdate");
        }, { timeout: 500 });
        await execution;
        producer.resolve();
        await closing.promise;
        const updates = (bus.events as AgentExecutionEvent[]).filter((event) => event.kind === "statusUpdate");
        expect(updates.map((event) => event.data.status.state)).toEqual([TaskState.TASK_STATE_FAILED]);
        expect(statusText(updates[0].data)).toBe("Execution timed out");
        const artifacts = (bus.events as AgentExecutionEvent[]).filter((event) => event.kind === "artifactUpdate");
        expect(artifacts.map((event) => event.data.lastChunk)).toEqual(partial ? [false] : []);
        expect(cancellationSeen).toBe(true);
        await vi.waitFor(() => expect(cleanupWarning).toHaveBeenCalledWith(
          expect.stringContaining("Stream cleanup failed"),
          expect.objectContaining({ message: "generator cleanup failed" }),
        ));
      } finally {
        producer.resolve();
        await execution;
        cleanupWarning.mockRestore();
      }
    });

    it("publishes only CANCELED when the client cancels a stalled stream", async () => {
      const stalled = deferred();
      const resume = deferred();
      const closed = deferred();
      const executor = {
        callAsync: vi.fn(),
        async *stream() {
          try {
            stalled.resolve();
            await resume.promise;
            yield { value: "late" };
          } finally {
            closed.resolve();
          }
        },
      };
      const agent = new ApCoreAgentExecutor({ executor, partConverter, executionTimeout: 4 });
      const bus = makeEventBus();
      const task = agent.execute(makeContext({ skillId: "test" }) as unknown as RequestContext, bus);
      try {
        await stalled.promise;
        await agent.cancelTask("task-1", bus);
        await task;
      } finally {
        resume.resolve();
        await closed.promise;
      }
      const updates = (bus.events as AgentExecutionEvent[]).filter((event) => event.kind === "statusUpdate");
      expect(updates.map((event) => event.data.status.state)).toEqual([TaskState.TASK_STATE_CANCELED]);
      expect(updates[0].data.contextId).toBe("ctx-1");
      expect(bus.events).toHaveLength(2);
    }, 2_000);

    it("passes globalDeadline to Context.create as epoch seconds, not ms-since-epoch via data", async () => {
      // apcore-js >= 0.31.0 (spec D-99/D-100/D-101): `BuiltinContextCreation`
      // reads only the first-class `Context.globalDeadline` field (epoch
      // SECONDS) and no longer consults `data[CTX_GLOBAL_DEADLINE]` at all.
      // The executor used to seed the deadline via `data` as a workaround for
      // apcore-js's pre-0.31 bug of ignoring that field; left unfixed after
      // the floor bump, the workaround would go silently inert and task
      // timeouts would stop being enforced by apcore's pipeline. This pins
      // the deadline reaching `Context.create` as a `globalDeadline` argument
      // in seconds, not milliseconds and not via `data`.
      const createSpy = vi.spyOn(Context, "create");
      const executor = makeExecutor({ answer: 42 });
      const registry = makeRegistry(["my-skill"]);
      const agent = new ApCoreAgentExecutor({
        executor,
        partConverter,
        registry,
        executionTimeout: 5, // seconds
      });

      const before = Date.now() / 1000;
      await agent.execute(makeContext({ skillId: "my-skill" }) as any, makeEventBus());
      const after = Date.now() / 1000;

      expect(createSpy).toHaveBeenCalled();
      const call = createSpy.mock.calls[0];
      const [, , , data, , globalDeadline] = call;

      // Not seeded via `data` any more.
      expect(data).toBeUndefined();

      // Epoch seconds (~1.8e9), not a ms-since-epoch value (~1.8e12) and not
      // a bare relative offset (~5).
      expect(globalDeadline).toBeGreaterThan(before + 5 - 1);
      expect(globalDeadline).toBeLessThan(after + 5 + 5);

      createSpy.mockRestore();
    });

    it("publishes input-required for APPROVAL_PENDING error", async () => {
      const err = new Error("Approval needed");
      (err as any).code = "APPROVAL_PENDING";
      const executor = { callAsync: vi.fn().mockRejectedValue(err) };
      const agent = new ApCoreAgentExecutor({
        executor,
        partConverter,

      });

      const bus = makeEventBus();
      await agent.execute(makeContext({ skillId: "test" }) as any, bus);

      const event = (bus.events[1] as AgentExecutionEvent).data as { status: { state: TaskState } };
      expect(event.status.state).toBe(TaskState.TASK_STATE_INPUT_REQUIRED);
    });

    it("publishes failed for generic execution error", async () => {
      const executor = { callAsync: vi.fn().mockRejectedValue(new Error("boom")) };
      const agent = new ApCoreAgentExecutor({
        executor,
        partConverter,

      });

      const bus = makeEventBus();
      await agent.execute(makeContext({ skillId: "test" }) as any, bus);

      const event = (bus.events[1] as AgentExecutionEvent).data as { status: { state: TaskState } };
      expect(event.status.state).toBe(TaskState.TASK_STATE_FAILED);
      expect(statusText(event)).toBe("Internal server error");
    });

    it("calls onStateChange callback", async () => {
      const onStateChange = vi.fn();
      const agent = new ApCoreAgentExecutor({
        executor: makeExecutor(),
        partConverter,

        onStateChange,
      });

      const bus = makeEventBus();
      await agent.execute(makeContext({ skillId: "test" }) as any, bus);

      expect(onStateChange).toHaveBeenCalledWith("submitted", "working");
      expect(onStateChange).toHaveBeenCalledWith("working", "completed");
    });
  });

  describe("cancelTask", () => {
    it("publishes canceled status event", async () => {
      const agent = new ApCoreAgentExecutor({
        executor: makeExecutor(),
        partConverter,

      });

      const bus = makeEventBus();
      await agent.cancelTask("task-1", bus);

      expect(bus.events).toHaveLength(1);
      const event = bus.events[0] as AgentExecutionEvent;
      expect(event.kind).toBe("statusUpdate");
      expect((event.data as { status: { state: TaskState } }).status.state).toBe(
        TaskState.TASK_STATE_CANCELED,
      );
    });
  });
});

// ---------------------------------------------------------------------------
// Failed-task error classification (callpact #33)
// ---------------------------------------------------------------------------

describe("failed-task error classification", () => {
  const partConverter = new PartConverter();

  /** Run one failing execution and return the terminal status message text. */
  async function terminalText(
    error: unknown,
    state: TaskState,
    opts: { discloseRefusalReason?: boolean } = {},
  ): Promise<string | undefined> {
    const executor = { callAsync: vi.fn().mockRejectedValue(error) };
    const agent = new ApCoreAgentExecutor({ executor, partConverter, ...opts });
    const bus = makeEventBus();
    await agent.execute(makeContext({ skillId: "test" }) as never, bus);
    const matching = (bus.events as AgentExecutionEvent[]).filter(
      (e) => (e as { data?: { status?: { state?: TaskState } } }).data?.status?.state === state,
    );
    expect(matching.length, `expected a ${state} status event`).toBeGreaterThan(0);
    return statusText((matching[0] as AgentExecutionEvent).data as never);
  }

  /** Run one failing execution and return the FAILED status message text. */
  async function failedText(error: unknown): Promise<string | undefined> {
    return terminalText(error, TaskState.TASK_STATE_FAILED);
  }

  /** Run one refused execution and return the REJECTED status message text. */
  async function rejectedText(
    error: unknown,
    opts: { discloseRefusalReason?: boolean } = {},
  ): Promise<string | undefined> {
    return terminalText(error, TaskState.TASK_STATE_REJECTED, opts);
  }

  it("lets an invalid-input error reach the caller", async () => {
    // srs FR-ERR-002/FR-ERR-006: a caller-fixable failure must carry detail.
    // Collapsing it to the generic string leaves an agent unable to tell a bad
    // argument from a crash, which is the whole point of the transport.
    const text = await failedText(
      new ModuleError(
        ErrorCodes.GENERAL_INVALID_INPUT,
        "Parameters '1' and 'l' cannot be used together",
      ),
    );
    expect(text).toContain("'1' and 'l' cannot be used together");
  });

  it("preserves canonical JSON Pointers in the failed task status", async () => {
    const text = await failedText(new ModuleError(
      ErrorCodes.SCHEMA_VALIDATION_ERROR,
      "Input validation failed",
      { errors: [{ path: "/items/0/width", keyword: "type", message: "must be integer" }] },
    ));
    expect(text).toContain("/items/0/width [type]: must be integer");
  });

  it("keeps an input validator failure generic in the failed task status", async () => {
    const error = new StandardValidationError("Input validation failed", [
      { path: "", keyword: "standardSchema", message: "Standard Schema validator failed" },
    ], { userFixable: false, aiGuidance: "Ask the module owner to inspect the validator" });

    expect(await failedText(error)).toBe("Internal server error");
  });

  it("names the field on a schema-validation error", async () => {
    const text = await failedText(
      new ModuleError(ErrorCodes.SCHEMA_VALIDATION_ERROR, "width: must be integer"),
    );
    expect(text).toContain("width");
  });

  it("rejects an ACL denial and says Access denied", async () => {
    // srs FR-ERR-003 / FR-ERR-012: the class of refusal reaches the caller, the
    // detail does not. This is the surface that matters on message/send, where
    // the response is a JSON-RPC `result` and the error code never reaches the
    // caller at all — the state and this message are the whole payload.
    const text = await rejectedText(
      new ModuleError(ErrorCodes.ACL_DENIED, "caller alice denied module admin.wipe"),
    );
    expect(text).toBe("Access denied");
    // "Task not found" sent an agent back to retry the one thing that was fine.
    expect(text).not.toBe("Task not found");
    expect(text).not.toContain("alice");
    expect(text).not.toContain("admin.wipe");
  });

  it.each([
    [ErrorCodes.APPROVAL_DENIED, "Approval denied"],
    [ErrorCodes.APPROVAL_TIMEOUT, "Approval timed out"],
  ])("rejects %s rather than failing it", async (code, expected) => {
    // srs FR-ERR-009 / FR-ERR-010. These used to reach the caller as -32603
    // "Internal server error" — the canonical *retryable* failure, for a call a
    // human had explicitly refused.
    const text = await rejectedText(new ModuleError(code, "approval 7f3c1e for alice@example.com"));
    expect(text).toBe(expected);
    expect(text).not.toBe("Internal server error");
    expect(text).not.toContain("alice@example.com");
    expect(text).not.toContain("7f3c1e");
  });

  it("publishes the pending approval correlation reference without the credential", async () => {
    const error = new ApprovalPendingError({ approvalId: "private-resume-credential" }, "test");
    error.details["approval_correlation_id"] = "approval-42";
    const executor = { callAsync: vi.fn().mockRejectedValue(error) };
    const agent = new ApCoreAgentExecutor({ executor, partConverter });
    const bus = makeEventBus();
    await agent.execute(makeContext({ skillId: "test" }) as never, bus);
    const pending = (bus.events as AgentExecutionEvent[]).find(
      (event) => event.kind === "statusUpdate" && event.data.status.state === TaskState.TASK_STATE_INPUT_REQUIRED,
    );
    expect(pending?.data).toMatchObject({
      metadata: { apcore: { approval_correlation_id: "approval-42" } },
    });
    expect(statusText(pending?.data as never)).toBe("Approval required");
    expect(JSON.stringify(bus.events)).not.toContain("private-resume-credential");
  });

  it.each([
    [ErrorCodes.POLICY_DENIED, TaskState.TASK_STATE_REJECTED, "Access denied"],
    [ErrorCodes.POLICY_EVALUATION_ERROR, TaskState.TASK_STATE_FAILED, "Policy evaluation failed"],
  ])("maps %s to its task state without disclosing policy details", async (code, state, message) => {
    const error = Object.assign(new ModuleError(code, "internal rule detail"), {
      aiGuidance: "private guidance",
    });
    expect(await terminalText(error, state, { discloseRefusalReason: true })).toBe(message);
  });

  it("carries the reason onto the task status when disclosure is enabled", async () => {
    // srs FR-ERR-011: the flag must move both surfaces together, or the
    // JSON-RPC error and the task status would disagree about the same refusal.
    const text = await rejectedText(
      new ModuleError(ErrorCodes.ACL_DENIED, "caller alice denied module admin.wipe"),
      { discloseRefusalReason: true },
    );
    expect(text).toContain("alice");
    expect(text).toContain("admin.wipe");
  });

  it("keeps the fixed message for an internal error", async () => {
    // srs FR-ERR-004 / FR-ERR-008.
    const text = await failedText(
      new ModuleError(
        ErrorCodes.GENERAL_INTERNAL_ERROR,
        "super secret internal detail leaking through",
      ),
    );
    expect(text).toBe("Internal server error");
  });

  it("appends aiGuidance for caller-fixable errors", async () => {
    // aiGuidance exists to tell an agent what to do next; the A2A caller sees
    // only this status message, so it is appended there.
    // ModuleError(code, message, details, cause, traceId, retryable, aiGuidance)
    const err = new ModuleError(
      ErrorCodes.GENERAL_INVALID_INPUT,
      "bad flag combination",
      {},
      undefined,
      undefined,
      undefined,
      "send either -1 or -l, not both",
    );
    expect(err.aiGuidance).toBe("send either -1 or -l, not both");
    const text = await failedText(err);
    expect(text).toContain("send either -1 or -l, not both");
  });

  it("withholds aiGuidance for internal errors", async () => {
    // DEPENDENCY_NOT_FOUND is the case that discriminates: apcore marks it
    // userFixable = true while the mapper sends it through the catch-all to
    // "Internal server error", so a userFixable-based gate would append the
    // guidance verbatim -- internal dependency-graph detail (module ids,
    // versions, env-var names, hostnames), none of which sanitizeMessage
    // strips.
    const err = new ModuleError(
      ErrorCodes.DEPENDENCY_NOT_FOUND,
      "boom",
      {},
      undefined,
      undefined,
      undefined,
      "module 'billing.charge' requires 'vault.secrets' >= 2.1; set VAULT_ADDR",
    );
    expect(err.userFixable, "precondition for this test").toBe(true);
    expect(await failedText(err)).toBe("Internal server error");

    const internal = new ModuleError(
      ErrorCodes.GENERAL_INTERNAL_ERROR,
      "boom",
      {},
      undefined,
      undefined,
      undefined,
      "inspect /var/log/secret.log",
    );
    expect(await failedText(internal)).toBe("Internal server error");
  });

  it("withholds aiGuidance when a module declares a masked error userFixable", async () => {
    // userFixable is author-settable, so gating on it let any module widen a
    // fixed per-class string. An ACL denial must stay exactly "Task not found"
    // (srs FR-ERR-003) whatever the module claims. The guidance here names the
    // very module the refusal must not disclose.
    const err = new ModuleError(
      ErrorCodes.ACL_DENIED,
      "caller alice denied admin.wipe",
      {},
      undefined,
      undefined,
      undefined,
      "ask an admin to grant you the 'admin.wipe' role",
      true,
    );
    expect(err.userFixable).toBe(true);
    expect(await rejectedText(err)).toBe("Access denied");
  });

  it("does not leak paths or tracebacks", async () => {
    // The redaction that the fixed string used to provide must survive the fix.
    const err = new ModuleError(
      ErrorCodes.GENERAL_INVALID_INPUT,
      'bad input at /home/deploy/app/secret.ts\nTraceback (most recent call last):\nFile "x.ts", line 42',
      {},
      undefined,
      undefined,
      undefined,
      "see /var/log/apcore/internal.log on db-prod-07",
    );
    const text = await failedText(err);
    expect(text).not.toContain("/home/deploy");
    expect(text).not.toContain("/var/log");
    expect(text).not.toContain("Traceback");
    expect(text).not.toContain("line 42");
  });
});
