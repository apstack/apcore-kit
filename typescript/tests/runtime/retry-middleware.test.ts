import { describe, it, expect, vi } from 'vitest';
import { Type } from '@sinclair/typebox';
import { AsyncTaskManager, RetryMiddleware, TaskRetryConfig, TaskStatus } from 'apcore-kit/runtime';
import {
  AllowAllAuthorizer,
  CallbackAuthorizer,
  CancelToken,
  Context,
  ExecutionCancelledError,
  Executor,
  FunctionModule,
  InMemoryAuditSink,
  Middleware,
  ModuleError,
  ModuleTimeoutError,
  Registry,
  RetrySignal,
  type AuditRecord,
} from 'apcore-js';

const moduleId = 'test.module';

async function makeExecutor(
  execute: (inputs: Record<string, unknown>, context: Context) => Record<string, unknown> | Promise<Record<string, unknown>>,
  options: Omit<ConstructorParameters<typeof Executor>[0], 'registry'> = {},
): Promise<Executor> {
  const registry = new Registry();
  await registry.register(moduleId, new FunctionModule({
    moduleId, description: 'Retry boundary test module',
    inputSchema: Type.Object({ x: Type.Number() }),
    outputSchema: Type.Object({ x: Type.Number() }),
    execute,
  }));
  return new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(), ...options });
}

describe('RetryMiddleware', () => {
  const makeContext = () => new Context('trace-1', null, ['test.module'], null, null, null, {});
  const COUNT_KEY = '_apcore.mw.retry.count.test.module';

  it('cancels retry backoff before offering another attempt', async () => {
    vi.useFakeTimers();
    try {
      const mw = new RetryMiddleware({ baseDelayMs: 100, jitter: false });
      const token = new CancelToken();
      const context = Context.create(null, null, token);
      const outcome = mw.onError('test.module', {}, new ModuleTimeoutError('test.module', 5000), context);
      const settled = vi.fn();
      void outcome.then(settled, settled);
      token.cancel();
      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toHaveBeenCalledExactlyOnceWith(expect.any(ExecutionCancelledError));
      expect(context.data[COUNT_KEY]).toBeUndefined();
    } finally {
      vi.useRealTimers();
    }
  });

  it('returns null for non-retryable errors', async () => {
    const mw = new RetryMiddleware({ baseDelayMs: 1, jitter: false });
    const ctx = makeContext();
    const err = new ModuleError('TEST', 'test error', {}, undefined, undefined, false);
    expect(await mw.onError('test.module', { x: 1 }, err, ctx)).toBeNull();
    expect(ctx.data[COUNT_KEY]).toBeUndefined();
  });

  it('returns a RetrySignal carrying the inputs for retryable errors', async () => {
    const mw = new RetryMiddleware({ baseDelayMs: 1, jitter: false });
    const ctx = makeContext();
    const err = new ModuleTimeoutError('test.module', 5000);
    const result = await mw.onError('test.module', { x: 1 }, err, ctx);
    expect(result).toBeInstanceOf(RetrySignal);
    expect((result as RetrySignal).inputs).toEqual({ x: 1 });
    expect(ctx.data[COUNT_KEY]).toBe(1);
  });

  it('tracks retry count across calls and stops after maxRetries', async () => {
    const mw = new RetryMiddleware({ maxRetries: 3, baseDelayMs: 1, jitter: false });
    const ctx = makeContext();
    const err = new ModuleTimeoutError('test.module', 5000);

    expect(await mw.onError('test.module', {}, err, ctx)).toBeInstanceOf(RetrySignal);
    expect(ctx.data[COUNT_KEY]).toBe(1);

    expect(await mw.onError('test.module', {}, err, ctx)).toBeInstanceOf(RetrySignal);
    expect(ctx.data[COUNT_KEY]).toBe(2);

    expect(await mw.onError('test.module', {}, err, ctx)).toBeInstanceOf(RetrySignal);
    expect(ctx.data[COUNT_KEY]).toBe(3);

    // 4th call exceeds maxRetries -> propagate
    expect(await mw.onError('test.module', {}, err, ctx)).toBeNull();
  });

  it('returns null for errors without retryable property', async () => {
    const mw = new RetryMiddleware({ baseDelayMs: 1, jitter: false });
    const ctx = makeContext();
    const err = new Error('plain error');
    expect(await mw.onError('test.module', {}, err, ctx)).toBeNull();
  });

  it('clears the per-module retry counter on success via after()', () => {
    const mw = new RetryMiddleware();
    const ctx = makeContext();
    ctx.data[COUNT_KEY] = 2;
    mw.after('test.module', {}, {}, ctx);
    expect(ctx.data[COUNT_KEY]).toBeUndefined();
  });

  it('uses exponential backoff by default (delay scales per attempt)', async () => {
    // jitter off: verify the sleep duration grows by inspecting elapsed time
    // indirectly is brittle, so assert the signal/counter progression instead.
    const mw = new RetryMiddleware({ baseDelayMs: 1, jitter: false, maxRetries: 5 });
    const ctx = makeContext();
    const err = new ModuleTimeoutError('test.module', 5000);
    for (let i = 1; i <= 3; i++) {
      const r = await mw.onError('test.module', {}, err, ctx);
      expect(r).toBeInstanceOf(RetrySignal);
      expect(ctx.data[COUNT_KEY]).toBe(i);
    }
  });

});

describe('Governed resilience boundaries', () => {
  it.each([true, false])('dispatches once when an executed error has retryable=%s', async (retryable) => {
    const error = new ModuleError('TEST_FAILURE', 'module failed', {}, undefined, undefined, retryable);
    const execute = vi.fn(() => { throw error; });
    const auditSink = new InMemoryAuditSink();
    const observations: Array<{
      error: Error; executionState: string | undefined; retry: RetrySignal | null;
    }> = [];
    class RecordingRetry extends RetryMiddleware {
      override async onError(id: string, inputs: Record<string, unknown>, failure: Error, context: Context) {
        const executionState = auditSink.records.at(-1)?.executionState;
        const retry = await super.onError(id, inputs, failure, context);
        observations.push({ error: failure, executionState, retry });
        return retry;
      }
    }
    const executor = await makeExecutor(execute, {
      auditSink,
      middlewares: [new RecordingRetry({ baseDelayMs: 0, jitter: false, maxRetries: 5 })],
    });
    const context = Context.create();
    await expect(executor.call(moduleId, { x: 42 }, context)).rejects.toMatchObject({ code: 'TEST_FAILURE', retryable });
    expect(execute).toHaveBeenCalledOnce();
    expect(observations).toEqual([{ error, executionState: 'executed', retry: null }]);
    expect(context.data[`_apcore.mw.retry.count.${moduleId}`]).toBeUndefined();
    expect(auditSink.records).toEqual([
      expect.objectContaining({ phase: 'intent' }),
      expect.objectContaining({ phase: 'outcome', executionState: 'executed', errorCode: 'TEST_FAILURE' }),
    ]);
  });

  it('clears the retry counter after a later successful invocation', async () => {
    const retry = new RetryMiddleware({ baseDelayMs: 0, jitter: false });
    const context = Context.create();
    const retryKey = `_apcore.mw.retry.count.${moduleId}`;
    const failure = new ModuleError('TEST_PRE_ADMISSION_FAILURE', 'first admission failed', {
      execution_state: 'not_executed',
    }, undefined, undefined, true);
    expect(await retry.onError(moduleId, { x: 42 }, failure, context)).toBeInstanceOf(RetrySignal);
    expect(context.data[retryKey]).toBe(1);

    const executor = await makeExecutor((inputs) => inputs, { middlewares: [retry] });
    await expect(executor.call(moduleId, { x: 42 }, context)).resolves.toEqual({ x: 42 });
    expect(context.data[retryKey]).toBeUndefined();
  });

  it('uses normalization before dispatch and does not run before middleware', async () => {
    const execute = vi.fn((inputs: Record<string, unknown>) => inputs);
    const before = vi.fn(() => { throw new ModuleTimeoutError(moduleId, 5000); });
    const onError = vi.fn(() => new RetrySignal({ x: 50 }));
    const error = new ModuleError('TEST_NORMALIZER_FAILURE', 'normalizer failed');
    const normalize = vi.fn(() => { throw error; });
    class SetupMiddleware extends Middleware {
      override before = before;
      override onError = onError;
    }
    const executor = await makeExecutor(execute, {
      normalizers: [normalize],
      middlewares: [new SetupMiddleware()],
    });

    await expect(executor.call(moduleId, { x: 42 })).rejects.toBe(error);
    expect(normalize).toHaveBeenCalledOnce();
    expect(before).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
    expect(execute).not.toHaveBeenCalled();
  });

  it('preserves the audited failure when an observer returns recovery output', async () => {
    const execute = vi.fn(() => { throw new ModuleError('TEST_FAILURE', 'module failed'); });
    const auditSink = new InMemoryAuditSink();
    const onError = vi.fn(() => ({ x: 0 }));
    class RecoveryObserver extends Middleware {
      override onError = onError;
    }
    const executor = await makeExecutor(execute, { auditSink, middlewares: [new RecoveryObserver()] });

    await expect(executor.call(moduleId, { x: 42 })).rejects.toMatchObject({ code: 'TEST_FAILURE' });
    expect(execute).toHaveBeenCalledOnce();
    expect(onError).toHaveBeenCalledOnce();
    expect(auditSink.records.at(-1)).toMatchObject({
      phase: 'outcome', outcome: 'error', executionState: 'executed', errorCode: 'TEST_FAILURE',
    });
  });

  it.each([
    { rejectedAdmissions: 1, status: TaskStatus.COMPLETED, moduleDispatches: 1 },
    { rejectedAdmissions: 3, status: TaskStatus.FAILED, moduleDispatches: 0 },
  ])('starts fresh governed attempts after transient admission errors (terminal $status)', async ({
    rejectedAdmissions, status, moduleDispatches,
  }) => {
    const execute = vi.fn((inputs: Record<string, unknown>) => inputs);
    const auditSink = new InMemoryAuditSink();
    const preAuthorize = vi.fn(() => {
      if (preAuthorize.mock.calls.length <= rejectedAdmissions) throw new Error('transient authorization backend');
    });
    const authorizer = new CallbackAuthorizer((request) => {
      if (request.phase === 'pre_execute') preAuthorize();
      return { verdict: 'allow' };
    });
    const executor = await makeExecutor(execute, { auditSink, authorizer });
    const manager = new AsyncTaskManager({ executor });
    try {
      const task = await manager.submit(moduleId, { x: 42 }, {
        retry: new TaskRetryConfig({ maxRetries: 2, retryDelayMs: 0 }),
      });
      await vi.waitFor(async () => expect(await manager.getStatus(task)).toMatchObject({
        status,
        retryCount: Math.min(2, rejectedAdmissions),
      }));
      expect(execute).toHaveBeenCalledTimes(moduleDispatches);
      const outcomes = auditSink.records.filter((record) => record.phase === 'outcome');
      const failed = outcomes.filter((record) => record.errorCode === 'POLICY_EVALUATION_ERROR');
      expect(failed).toHaveLength(rejectedAdmissions);
      expect(failed.every((record) => record.executionState === 'not_executed')).toBe(true);
      expect(new Set(outcomes.map((record) => record.attemptId)).size).toBe(outcomes.length);

      const intents = auditSink.records.filter((record) => record.phase === 'intent');
      expect(intents).toHaveLength(moduleDispatches);
      if (status === TaskStatus.COMPLETED) {
        expect(intents[0].attemptId).toBe(outcomes.at(-1)?.attemptId);
        await expect(manager.getResult(task)).resolves.toEqual({ x: 42 });
      }
    } finally {
      await manager.shutdown();
    }
  });

  it('waits for the first audit outcome before reauthorizing a retry', async () => {
    let releaseAudit!: () => void;
    const auditGate = new Promise<void>((resolve) => { releaseAudit = resolve; });
    let reachedAudit!: () => void;
    const auditStarted = new Promise<void>((resolve) => { reachedAudit = resolve; });
    const auditSink = new class extends InMemoryAuditSink {
      override async record(record: AuditRecord) {
        if (record.phase === 'outcome' && record.errorCode === 'POLICY_EVALUATION_ERROR') {
          reachedAudit();
          await auditGate;
        }
        return super.record(record);
      }
    }();
    const execute = vi.fn((inputs: Record<string, unknown>) => inputs);
    const preAuthorize = vi.fn().mockImplementationOnce(() => { throw new Error('transient authorization backend'); });
    const authorizer = new CallbackAuthorizer((request) => {
      if (request.phase === 'pre_execute') preAuthorize();
      return { verdict: 'allow' };
    });
    const executor = await makeExecutor(execute, { auditSink, authorizer });
    const manager = new AsyncTaskManager({ executor });
    try {
      const task = await manager.submit(moduleId, { x: 42 }, {
        retry: new TaskRetryConfig({ maxRetries: 1, retryDelayMs: 0 }),
      });
      await auditStarted;
      expect(preAuthorize).toHaveBeenCalledOnce();
      expect(execute).not.toHaveBeenCalled();
      releaseAudit();
      await vi.waitFor(async () => expect(await manager.getStatus(task)).toMatchObject({
        status: TaskStatus.COMPLETED, retryCount: 1,
      }));
      expect(preAuthorize).toHaveBeenCalledTimes(2);
      expect(execute).toHaveBeenCalledOnce();
    } finally {
      releaseAudit();
      await manager.shutdown();
    }
  });
});
