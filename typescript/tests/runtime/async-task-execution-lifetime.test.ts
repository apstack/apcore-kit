import { describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import { AsyncTaskManager, InMemoryTaskStore, TaskRetryConfig } from 'apcore-kit/runtime';
import { AllowAllAuthorizer, InMemoryAuditSink, CancelToken } from 'apcore-js';
import { Context } from 'apcore-js';
import { Executor } from 'apcore-js';
import { Registry } from 'apcore-js';

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  return { promise: new Promise<void>((complete) => { resolve = complete; }), resolve: () => resolve() };
}
const turn = (): Promise<void> => new Promise((resolve) => setImmediate(resolve));

function cancellationFixture() {
  const started = deferred();
  const cleanup = deferred();
  const state = { cleaned: false };
  const registry = new Registry();
  registry.register('test.cleanup', {
    description: 'Cooperative execution with delayed finalization',
    inputSchema: Type.Object({}), outputSchema: Type.Object({}),
    async execute(_inputs: Record<string, unknown>, context: Context): Promise<Record<string, unknown>> {
      started.resolve();
      try {
        await new Promise<void>((resolve) => {
          if (context.signal.aborted) resolve();
          else context.signal.addEventListener('abort', () => { resolve(); }, { once: true });
        });
      } finally {
        await cleanup.promise;
        state.cleaned = true;
      }
      return {};
    },
  });
  return { executor: Executor.fromRegistry(registry, { authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() }), started, cleanup, state };
}

describe('async task execution lifetime', () => {
  it.each([false, true])('publishes timeout failure before cleanup and retains shutdown ownership after record removal=%s', async (removeRecord) => {
    const fixture = cancellationFixture();
    const manager = new AsyncTaskManager({ executor: fixture.executor, maxConcurrent: 1 });
    const context = Context.create(null, null, new CancelToken(), {}, null, Date.now() / 1000 + 0.05);
    const taskId = await manager.submit('test.cleanup', {}, { context });
    let stopping: Promise<void> | undefined;
    try {
      await fixture.started.promise;
      await expect.poll(async () => (await manager.getStatus(taskId))?.status).toBe('failed');
      const failed = await manager.getStatus(taskId);
      expect(failed?.error).toContain('timed out');
      expect(failed?.completedAt).not.toBeNull();
      expect(fixture.state.cleaned).toBe(false);
      if (removeRecord) await manager.cleanup(0);
      const next = await manager.submit('test.cleanup', {});
      await turn();
      expect((await manager.getStatus(next))?.status).toBe('pending');
      let stopped = false;
      stopping = manager.shutdown().then(() => { stopped = true; });
      await turn();
      expect(stopped).toBe(false);
    } finally {
      fixture.cleanup.resolve();
      await (stopping ?? manager.shutdown());
    }
    expect(fixture.state.cleaned).toBe(true);
  });

  it('does not retry a timeout after dispatch while the original execution drains', async () => {
    const fixture = cancellationFixture();
    const manager = new AsyncTaskManager({ executor: fixture.executor, maxConcurrent: 1 });
    const context = Context.create(null, null, new CancelToken(), {}, null, Date.now() / 1000 + 0.05);
    const taskId = await manager.submit('test.cleanup', {}, {
      context, retry: new TaskRetryConfig({ maxRetries: 1, retryDelayMs: 0 }),
    });
    try {
      await fixture.started.promise;
      await expect.poll(async () => (await manager.getStatus(taskId))?.status).toBe('failed');
      expect((await manager.getStatus(taskId))?.retryCount).toBe(0);
      expect(fixture.state.cleaned).toBe(false);
      const next = await manager.submit('test.cleanup', {});
      await turn();
      expect((await manager.getStatus(next))?.status).toBe('pending');
    } finally { fixture.cleanup.resolve(); await manager.shutdown(); }
  });

  it.each([false, true])('joins already cancelled workers even after cleanup removes records=%s', async (removeRecords) => {
    const fixture = cancellationFixture();
    const manager = new AsyncTaskManager({ executor: fixture.executor });
    const taskId = await manager.submit('test.cleanup', {});
    await fixture.started.promise;
    let cancelled = false;
    const cancel = manager.cancel(taskId).then((accepted) => { cancelled = accepted; });
    await expect.poll(async () => (await manager.getStatus(taskId))?.status).toBe('cancelled');
    expect(fixture.state.cleaned).toBe(false);
    if (removeRecords) await manager.cleanup(0);
    let stopped = false;
    const stopping = manager.shutdown().then(() => { stopped = true; });
    try {
      await turn();
      expect(stopped).toBe(false);
      expect(cancelled).toBe(false);
    } finally { fixture.cleanup.resolve(); await Promise.all([stopping, cancel]); }
    expect(fixture.state.cleaned).toBe(true);
    expect(cancelled).toBe(true);
  });

  it('holds the concurrency slot until cancelled execution finalizers complete', async () => {
    const fixture = cancellationFixture();
    const manager = new AsyncTaskManager({ executor: fixture.executor, maxConcurrent: 1 });
    const first = await manager.submit('test.cleanup', {});
    await fixture.started.promise;
    const cancel = manager.cancel(first);
    await expect.poll(async () => (await manager.getStatus(first))?.status).toBe('cancelled');
    const second = await manager.submit('test.cleanup', {});
    await turn();
    try { expect((await manager.getStatus(second))?.status).toBe('pending'); }
    finally { fixture.cleanup.resolve(); await Promise.all([cancel, manager.shutdown()]); }
  });

  it('joins an active reaper store sweep before stop resolves', async () => {
    const started = deferred();
    const finishSweep = deferred();
    class DelayedStore extends InMemoryTaskStore {
      override async listExpired(): Promise<[]> {
        started.resolve(); await finishSweep.promise; return [];
      }
    }
    const manager = new AsyncTaskManager({ executor: cancellationFixture().executor, store: new DelayedStore() });
    const reaper = await manager.startReaper({ sweepIntervalMs: 1 });
    await started.promise;
    let stopped = false;
    const stopping = reaper.stop().then(() => { stopped = true; });
    try { await turn(); expect(stopped).toBe(false); }
    finally { finishSweep.resolve(); await stopping; await manager.shutdown(); }
  });
});
