import { describe, expect, it, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { NoopAuditSink, AllowAllAuthorizer, APCore, CallBudget, CancelToken, Context, Executor, InMemoryAuditSink, ModuleError, Registry } from 'apcore-js';
import { AsyncTaskManager, InMemoryTaskStore, TaskRetryConfig, TaskStatus, type TaskInfo, type TaskStore } from 'apcore-kit/runtime';

describe('AsyncTaskManager invocation context', () => {
  it('preserves caller budget and progress when it binds a child token', async () => {
    const token = new CancelToken();
    const progress = vi.fn();
    const budget = new CallBudget({ maxCalls: 1 });
    const context = Context.create(null, null, token).withBudget(budget).withProgressReporter(progress);
    const registry = new Registry();
    registry.register('background.task', {
      description: 'A background task with caller-owned controls',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      async execute(_inputs: Record<string, unknown>, invocation: Context) {
        await invocation.reportProgress(1, 1, 'ready');
        return { ready: true };
      },
    });
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink() });
    const manager = new AsyncTaskManager(executor);
    try {
      const first = await manager.submit('background.task', {}, context);
      await vi.waitFor(async () => expect((await manager.getStatus(first))?.status).toBe(TaskStatus.COMPLETED));
      expect(progress).toHaveBeenCalledWith(1, 1, 'ready');
      expect(budget.snapshot().callsUsed).toBe(1);

      const second = await manager.submit('background.task', {}, context);
      await vi.waitFor(async () => expect((await manager.getStatus(second))?.status).toBe(TaskStatus.FAILED));
      expect(progress).toHaveBeenCalledTimes(1);
      expect(token.isCancelled).toBe(false);
    } finally {
      await manager.shutdown();
    }
  });
});

describe('AsyncTaskManager governed retry boundary', () => {
  it.each(['executed', 'unknown', undefined])('does not redispatch state %s', async (executionState) => {
    const run = vi.fn().mockRejectedValue(new ModuleError('MODULE_UNAVAILABLE', 'Unavailable', {
      execution_state: executionState,
    }, undefined, undefined, true));
    const manager = new AsyncTaskManager({ callAsync: run });
    try {
      const task = await manager.submit('background.task', {}, {
        retry: new TaskRetryConfig({ maxRetries: 1, retryDelayMs: 0 }),
      });
      await vi.waitFor(async () => expect((await manager.getStatus(task))?.status).toBe(TaskStatus.FAILED));
      expect(run).toHaveBeenCalledTimes(1);
      expect((await manager.getStatus(task))?.retryCount).toBe(0);
    } finally {
      await manager.shutdown();
    }
  });
});

describe('AsyncTaskManager task-store persistence', () => {
  it('writes running and terminal transitions to a store that takes snapshots', async () => {
    const store: TaskStore = new class extends InMemoryTaskStore {
      override async save(task: TaskInfo) { await super.save(structuredClone(task)); }
    }();
    let complete!: (result: Record<string, unknown>) => void;
    const result = new Promise<Record<string, unknown>>((resolve) => { complete = resolve; });
    const manager = new AsyncTaskManager({ callAsync: () => result }, { store });
    try {
      const task = await manager.submit('background.task');
      await vi.waitFor(async () => expect((await store.get(task))?.status).toBe(TaskStatus.RUNNING));
      complete({ ready: true });
      await vi.waitFor(async () => expect(await store.get(task)).toMatchObject({
        status: TaskStatus.COMPLETED,
        result: { ready: true },
      }));
    } finally {
      complete({});
      await manager.shutdown();
    }
  });
});

describe('background task context', () => {
  it('uses the settled Core outcome when module error details disagree', async () => {
    const audit = new InMemoryAuditSink();
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: audit });
    const id = 'background.outcome';
    const execute = vi.fn(() => {
      throw new ModuleError('MODULE_EXECUTE_ERROR', 'Operation failed', {
        execution_state: 'not_executed',
      }, undefined, undefined, true);
    });
    await client.register(id, { description: 'Report a failure after dispatch', inputSchema: {}, outputSchema: {}, execute });
    const manager = new AsyncTaskManager({ executor: client.executor });
    try {
      const taskId = await manager.submit(id, {}, {
        retry: new TaskRetryConfig({ maxRetries: 1, retryDelayMs: 0 }),
      });
      await vi.waitFor(async () => expect((await manager.getStatus(taskId))?.status).toBe('failed'));
      expect(await manager.getStatus(taskId)).toMatchObject({ retryCount: 0 });
      expect(execute).toHaveBeenCalledOnce();
      expect(audit.records.filter(record => record.phase === 'outcome').map(record => record.executionState))
        .toEqual(['executed']);
    } finally {
      await manager.shutdown();
    }
  });

  it('does not retry exhausted budgets in the background task loop', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const id = 'budget.run';
    const execute = vi.fn(() => ({}));
    await client.register(id, { description: 'Budget test task', inputSchema: {}, outputSchema: {}, execute });
    const manager = new AsyncTaskManager({ executor: client.executor });
    const budget = new CallBudget({ maxCalls: 0 });
    try {
      const taskId = await manager.submit(id, {}, {
        context: Context.create().withBudget(budget),
        retry: new TaskRetryConfig({ maxRetries: 1, retryDelayMs: 0 }),
      });
      await vi.waitFor(async () => expect((await manager.getStatus(taskId))?.status).toBe('failed'));
      expect(await manager.getStatus(taskId)).toMatchObject({ retryCount: 0 });
      expect(execute).not.toHaveBeenCalled();
    } finally {
      await manager.shutdown();
    }
  });
});

describe('background task context', () => {
  it('preserves interactions and budget on the background task cancellation context', async () => {
    const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const manager = new AsyncTaskManager({ executor: client.executor });
    const id = 'interaction.background';
    await client.register(id, {
      description: 'Call back from a background task', inputSchema: Type.Object({}), outputSchema: Type.Object({}),
      async execute(_input: unknown, context: Context) {
        await context.reportProgress(1);
        context.recordCost(2);
        return { response: await context.elicit('Continue?') };
      },
    });
    const progress = vi.fn();
    const budget = new CallBudget({ maxCalls: 1, maxCost: 2 });
    const context = Context.create().withProgressReporter(progress).withElicitationHandler(() => ({ action: 'cancel' }))
      .withBudget(budget);
    try {
      const task = await manager.submit(id, {}, { context });
      await vi.waitFor(async () => expect((await manager.getStatus(task))?.status).toBe('completed'));
      await expect(manager.getResult(task)).resolves.toEqual({ response: { action: 'cancel' } });
      expect(progress).toHaveBeenCalledOnce();
      expect(budget.snapshot()).toEqual({ callsUsed: 1, callsReserved: 0, costUsed: 2 });
    } finally {
      await manager.shutdown();
    }
  });
});
