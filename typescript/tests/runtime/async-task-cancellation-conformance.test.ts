/** Cross-language conformance driver for `async_task_cancellation.json`. */

import { describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  ModuleError,
} from 'apcore-js';
import { TaskLimitExceededError } from '../../src/runtime/errors.js';
import {
  AsyncTaskManager,
  TaskRetryConfig,
  type ExecutorProtocol,
} from 'apcore-kit/runtime';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'runtime',
  'async_task_cancellation.json',
);

interface CancellationCase {
  readonly id: string;
  readonly action: string;
  readonly max_tasks?: number;
  readonly max_concurrent?: number;
  readonly expected_error?: string;
  readonly expected_final_status?: string;
  readonly max_retries?: number;
  readonly retry_delay_ms?: number;
  readonly backoff_multiplier?: number;
  readonly expected_no_attempt_after_cancel?: boolean;
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly CancellationCase[];
};

function caseFor(id: string): CancellationCase {
  const found = fixture.test_cases.find((testCase) => testCase.id === id);
  if (!found) throw new Error(`async_task_cancellation.json has no case '${id}'`);
  return found;
}

/** Occupies its slot until the cancellation signal arrives. */
const blockingExecutor: ExecutorProtocol = {
  callAsync(_id, _inputs, context): Promise<Record<string, unknown>> {
    return new Promise((resolve) => {
      const signal = context?.cancelToken?.signal;
      if (signal?.aborted) resolve({});
      else signal?.addEventListener("abort", () => resolve({}), { once: true });
    });
  },
};

describe('Conformance: async_task_cancellation.json', () => {
  it('submit_over_capacity_raises_task_limit_exceeded', async () => {
    const testCase = caseFor('submit_over_capacity_raises_task_limit_exceeded');
    const manager = new AsyncTaskManager(blockingExecutor, {
      maxConcurrent: testCase.max_concurrent,
      maxTasks: testCase.max_tasks,
    });

    const first = await manager.submit('demo.blocking', {});
    let thrown: unknown = null;
    try {
      await manager.submit('demo.blocking', {});
    } catch (error) {
      thrown = error;
    }

    expect(thrown).not.toBeNull();
    expect(thrown).toBeInstanceOf(TaskLimitExceededError);
    expect((thrown as TaskLimitExceededError).code).toBe(testCase.expected_error);
    // The first task still owns the only slot.
    expect((await manager.getStatus(first))?.status).toBe('running');

    // Stop the transient task so its token does not leak into the next test.
    await manager.cancel(first);
  });

  it('cancel_during_backoff_stops_further_retries', async () => {
    const testCase = caseFor('cancel_during_backoff_stops_further_retries');
    const execute = vi.fn().mockRejectedValue(new ModuleError('MODULE_UNAVAILABLE', 'Unavailable', {
      execution_state: 'not_executed',
    }, undefined, undefined, true));
    const manager = new AsyncTaskManager({ callAsync: execute });
    vi.useFakeTimers();
    try {
      const task = await manager.submit('demo.flaky', {}, { retry: new TaskRetryConfig({
        maxRetries: testCase.max_retries,
        retryDelayMs: testCase.retry_delay_ms,
        backoffMultiplier: testCase.backoff_multiplier,
      }) });
      await vi.advanceTimersByTimeAsync(0);
      expect(await manager.getStatus(task)).toMatchObject({ status: 'pending', retryCount: 1 });
      const before = execute.mock.calls.length;
      expect(await manager.cancel(task)).toBe(true);
      await vi.runAllTimersAsync();
      expect((await manager.getStatus(task))?.status).toBe(testCase.expected_final_status);
      expect(execute.mock.calls.length === before).toBe(testCase.expected_no_attempt_after_cancel);
    } finally {
      await manager.shutdown();
      vi.useRealTimers();
    }
  });

  it('drives every fixture case', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'cancel_during_backoff_stops_further_retries',
      'submit_over_capacity_raises_task_limit_exceeded',
    ]);
  });
});
