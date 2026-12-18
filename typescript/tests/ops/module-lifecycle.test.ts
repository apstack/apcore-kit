import { describe, expect, it, vi } from "vitest";
import {
  AllowAllAuthorizer,
  InMemoryAuditSink,
  InMemoryApprovalHandler,
  ModuleLoadError,
  STREAMING_MARKER,
  createAnnotations,
} from "apcore-js";
import { createApp } from "apcore-kit/app";
import type { ApCoreEvent } from "apcore-kit/runtime";

const target = "lifecycle.counter";
const reloadControl = "system.control.reload_module";

function gate() {
  let release!: () => void;
  const ready = new Promise<void>((resolve) => { release = resolve; });
  return { ready, release };
}

function counter(events: string[]) {
  const started = gate();
  const pending = gate();
  let count = 0;
  return {
    started,
    pending,
    module: {
      description: "Counter with transferable state",
      inputSchema: { type: "object", properties: { hold: { type: "boolean" } } },
      outputSchema: { type: "object", properties: { count: { type: "integer" } } },
      async execute(inputs: Record<string, unknown>) {
        if (inputs.hold) {
          started.release();
          await pending.ready;
          count++;
          events.push("finish");
        }
        return { count };
      },
      onSuspend() {
        events.push("suspend");
        return { count };
      },
      onResume(state: Record<string, unknown> | null) {
        events.push("resume");
        count = state?.count as number;
      },
      onUnload() { events.push("unload"); },
    },
  };
}

describe("Kit reload lifecycle", () => {
  it("joins declined candidate cleanup before shutdown and rejects a callback self-wait", async () => {
    const loading = gate();
    const releaseLoad = gate();
    const cleaning = gate();
    const releaseCleanup = gate();
    const events: string[] = [];
    const candidate = {
      ...counter(events).module,
      async onLoad() {
        loading.release();
        await releaseLoad.ready;
      },
      async onUnload() {
        try {
          await expect(app.shutdown()).rejects.toMatchObject({ code: "GENERAL_INVALID_INPUT" });
        } finally {
          cleaning.release();
          await releaseCleanup.ready;
        }
        events.push("candidate unloaded");
      },
    };
    const app = await createApp({
      candidateLoader: () => candidate,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    await app.registry.register(target, counter(events).module);
    const reloading = app.executor.call(reloadControl, { module_id: target, lifecycle: {} });
    try {
      await loading.ready;
      const shutdown = app.startShutdown();
      releaseLoad.release();
      await cleaning.ready;
      expect(shutdown.snapshot().status).toBe("pending");
      expect(events).not.toContain("unload");
      releaseCleanup.release();
      await expect(reloading).resolves.toMatchObject({
        success: false,
        lifecycle_report: {
          modules: [{ error: { code: "MODULE_RELOAD_CONFLICT", phase: "committing" } }],
        },
      });
      await expect(shutdown.wait()).resolves.toMatchObject({ status: "completed" });
      expect(events.slice(-2)).toEqual(["candidate unloaded", "unload"]);
    } finally {
      releaseLoad.release();
      releaseCleanup.release();
      await reloading;
      await app.shutdown();
    }
  });

  it("keeps the current module ready when a candidate cannot be loaded", async () => {
    const events: string[] = [];
    const current = {
      ...counter(events).module,
      onLoad() { events.push("load"); },
    };
    const app = await createApp({
      candidateLoader: () => { throw new Error("candidate unavailable"); },
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    await app.registry.register(target, current);
    const handle = app.registry.currentGenerationHandle(target);
    try {
      await expect(app.executor.call(reloadControl, { module_id: target, reason: "conformance" }))
        .rejects.toMatchObject({ code: "RELOAD_FAILED" });
      expect(app.registry.get(target)).toBe(current);
      expect(app.registry.currentGenerationHandle(target)).toEqual(handle);
      expect(app.registry.admissionsOpen(handle)).toBe(true);
      expect(events).toEqual(["load"]);
    } finally {
      await app.close();
    }
  });

  it("keeps reloading selected slots if the secondary Ops audit store fails after publication", async () => {
    const append = vi.fn(() => { throw new Error("audit service offline"); });
    const events: ApCoreEvent[] = [];
    const app = await createApp({
      auditStore: { append, query: () => [] },
      candidateLoader: () => counter([]).module,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    app.eventEmitter!.subscribe({
      eventPattern: "apcore.module.reloaded",
      onEvent(event) { events.push(event); },
    });
    for (const id of ["lifecycle.first", "lifecycle.second"]) {
      await app.registry.register(id, counter([]).module, "2.3.4");
    }
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await expect(app.executor.call(reloadControl, { path_filter: "lifecycle.*", lifecycle: {} }))
        .resolves.toMatchObject({
          success: true,
          reloaded_modules: ["lifecycle.first", "lifecycle.second"],
          lifecycle_report: { status: "completed" },
        });
      await app.eventEmitter!.flush();
      expect(append).toHaveBeenCalledTimes(2);
      expect(events.map((event) => event.data)).toEqual([
        expect.objectContaining({ previous_version: "2.3.4", new_version: "2.3.4" }),
        expect.objectContaining({ previous_version: "2.3.4", new_version: "2.3.4" }),
      ]);
    } finally {
      warn.mockRestore();
      await app.close();
    }
  });

  it.each([false, true])("keeps an earlier replacement when a later bulk candidate fails (recovery failure: %s)", async (recoveryFails) => {
    const firstId = "lifecycle.first";
    const secondId = "lifecycle.second";
    const events: string[] = [];
    const first = counter([]).module;
    const replacement = counter([]).module;
    const second = {
      ...counter(events).module,
      onLoad() { events.push("original load"); },
      onDrainAborted() {
        events.push("recover original");
        if (recoveryFails) throw new ModuleLoadError(secondId, "original readiness recovery refused");
      },
    };
    const candidateObservations: Array<{ incumbent: unknown; admissionsOpen: boolean }> = [];
    const rejected = {
      ...counter([]).module,
      onLoad() {
        candidateObservations.push({
          incumbent: app.registry.get(secondId),
          admissionsOpen: app.registry.admissionsOpen(original),
        });
        throw new Error("candidate refused");
      },
    };
    const app = await createApp({
      candidateLoader: (moduleId) => moduleId === firstId ? replacement : rejected,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    await app.registry.register(firstId, first);
    await app.registry.register(secondId, second);
    const original = app.registry.currentGenerationHandle(secondId);
    try {
      await expect(app.executor.call(reloadControl, { path_filter: "lifecycle.*", lifecycle: {} }))
        .resolves.toMatchObject({
          success: false,
          reloaded_modules: [firstId],
          lifecycle_report: { modules: [
            { module_id: firstId, outcome: "reloaded" },
            {
              module_id: secondId,
              compensation: recoveryFails ? "failed" : "restored",
              error: { code: "GENERAL_INTERNAL_ERROR", phase: "loading" },
            },
          ] },
        });
      expect(candidateObservations).toHaveLength(1);
      expect(candidateObservations[0]!.incumbent).toBe(second);
      expect(candidateObservations[0]!.admissionsOpen).toBe(false);
      expect(app.registry.get(firstId)).toBe(replacement);
      expect(app.registry.get(secondId)).toBe(second);
      expect(app.registry.currentGenerationHandle(secondId)).toEqual(original);
      expect(app.registry.admissionsOpen(original)).toBe(!recoveryFails);
      expect(events).toEqual(["original load", "suspend", "recover original"]);
    } finally {
      await app.close();
    }
  });

  it("emits a sanitized lifecycle event for a failed candidate load hook", async () => {
    const events: ApCoreEvent[] = [];
    const app = await createApp({
      candidateLoader: () => ({
        ...counter([]).module,
        onLoad() { throw new Error("private replacement diagnostics"); },
      }),
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    app.eventEmitter!.subscribe({
      eventPattern: "apcore.registry.module_*failed",
      onEvent(event) { events.push(event); },
    });
    await app.registry.register(target, counter([]).module);
    try {
      const result = await app.executor.call(reloadControl, { module_id: target, lifecycle: {} });
      expect(result).toMatchObject({
        success: false,
        lifecycle_report: { modules: [{ compensation: "restored", outcome: "failed" }] },
      });
      await app.eventEmitter!.flush();
      expect(events).toEqual([
        expect.objectContaining({
          eventType: "apcore.registry.module_reload_failed",
          data: expect.objectContaining({ error: { code: "GENERAL_INTERNAL_ERROR", phase: "loading" } }),
        }),
      ]);
      expect(JSON.stringify([result, events])).not.toContain("private replacement diagnostics");
    } finally {
      await app.close();
    }
  });

  it.each([
    ["module_lifecycle.reload.single_transfers_drained_state", { module_id: target }],
    ["module_lifecycle.reload.filter_transfers_drained_state", { path_filter: "lifecycle.*" }],
  ])("%s", async (_id, selector) => {
    const events: string[] = [];
    const published: ApCoreEvent[] = [];
    const original = counter(events);
    const replacement = counter(events);
    const app = await createApp({
      candidateLoader: () => replacement.module,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    await app.registry.register(target, original.module);
    app.eventEmitter!.subscribe({
      eventPattern: "apcore.module.reloaded",
      onEvent(event) { published.push(event); },
    });
    const handle = app.registry.currentGenerationHandle(target);
    const active = app.executor.call(target, { hold: true });
    let reload: Promise<Record<string, unknown>> | undefined;
    try {
      await original.started.ready;
      reload = app.executor.call(reloadControl, { ...selector, reason: "conformance", lifecycle: {} });
      await vi.waitFor(() => expect(app.registry.admissionsOpen(handle)).toBe(false));
      expect(published).toEqual([]);
      original.pending.release();
      expect(await active).toEqual({ count: 1 });
      const result = await reload;
      expect(result).toMatchObject({
        success: true,
        lifecycle_report: { status: "completed", modules: [{ outcome: "reloaded" }] },
      });
      if ("module_id" in selector) {
        expect(result).toMatchObject({ previous_version: "1.0.0", new_version: "1.0.0" });
      } else {
        expect(result).not.toHaveProperty("previous_version");
        expect(result).not.toHaveProperty("new_version");
      }
      expect(await app.executor.call(target, {})).toEqual({ count: 1 });
      await app.eventEmitter!.flush();
      expect(published).toHaveLength(1);
      expect(published[0]!.data.operation_id).toEqual(
        (result.lifecycle_report as Record<string, unknown>).operation_id,
      );
      expect(events).toEqual(["finish", "suspend", "resume", "unload"]);
    } finally {
      original.pending.release();
      await Promise.allSettled([active, reload]);
      await app.close();
    }
  });

  it("module_lifecycle.phase_b.drain_finishes_stream", async () => {
    const events: string[] = [];
    const entered = gate();
    const release = gate();
    const replacement = counter(events);
    const original = {
      ...counter(events).module,
      annotations: createAnnotations({ streaming: true }),
      [STREAMING_MARKER]: true,
      async *stream() {
        entered.release();
        await release.ready;
        yield { count: 1 };
        events.push("stream_finished");
      },
      onDrain() { events.push("drain"); release.release(); },
      onDrainAborted() {},
      onSuspend() { events.push("suspend"); return { count: 1 }; },
    };
    const app = await createApp({
      candidateLoader: () => replacement.module,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      registerSysModules: true,
      enableEvents: true,
    });
    await app.registry.register(target, original);
    const consuming = (async () => {
      const chunks: Record<string, unknown>[] = [];
      for await (const chunk of app.executor.stream(target, {})) chunks.push(chunk);
      return chunks;
    })();
    try {
      await entered.ready;
      const result = await app.executor.call(reloadControl, { module_id: target, reason: "conformance", lifecycle: {} });
      expect(result).toMatchObject({ success: true });
      expect(await consuming).toEqual([{ count: 1 }]);
      expect(await app.executor.call(target, {})).toEqual({ count: 1 });
      expect(events).toEqual(["drain", "stream_finished", "suspend", "resume", "unload"]);
    } finally {
      release.release();
      await Promise.allSettled([consuming]);
      await app.close();
    }
  });

  it("module_lifecycle.phase_b.approval_denied_preserves_generation", async () => {
    const events: string[] = [];
    const candidateLoader = vi.fn(() => counter(events).module);
    const app = await createApp({
      candidateLoader,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("rejected"),
      registerSysModules: true,
      enableEvents: true,
    });
    const observed: ApCoreEvent[] = [];
    app.eventEmitter!.subscribe({
      eventPattern: "apcore.module.reloaded",
      onEvent(event) { observed.push(event); },
    });
    await app.registry.register(target, counter(events).module);
    const generation = app.registry.currentGenerationHandle(target);
    try {
      await expect(app.executor.call(reloadControl, {
        module_id: target, reason: "conformance", lifecycle: {},
      })).rejects.toMatchObject({ code: "APPROVAL_DENIED" });
      await app.eventEmitter!.flush();
      expect(observed).toEqual([]);
      expect(candidateLoader).not.toHaveBeenCalled();
      expect(app.registry.currentGenerationHandle(target)).toEqual(generation);
      expect(await app.executor.call(target, {})).toEqual({ count: 0 });
    } finally {
      await app.close();
    }
  });
});
