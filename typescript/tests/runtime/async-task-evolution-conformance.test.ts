/** Cross-language conformance driver for `async_task_evolution.json`. */

import { describe, expect, it, vi } from 'vitest';
import { ModuleError } from 'apcore-js';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  AsyncTaskManager,
  InMemoryTaskStore,
  TaskRetryConfig,
  TaskStatus,
  type ExecutorProtocol,
  type TaskInfo,
} from 'apcore-kit/runtime';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'runtime',
  'async_task_evolution.json',
);

interface EvolutionCase {
  readonly id: string;
  readonly action: string;
  readonly task_info?: Record<string, any>;
  readonly stored_tasks?: ReadonlyArray<Record<string, any>>;
  readonly stored_expired_tasks?: ReadonlyArray<Record<string, any>>;
  readonly now_timestamp?: number;
  readonly config?: { reaper?: { ttl_seconds: number; sweep_interval_ms: number } };
  readonly retry_config?: {
    max_retries?: number;
    retry_delay_ms: number;
    backoff_multiplier: number;
    max_retry_delay_ms: number;
  };
  readonly lookup_id?: string;
  readonly status_filter?: string;
  readonly expected: Record<string, any>;
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly EvolutionCase[];
};

function caseFor(id: string): EvolutionCase {
  const found = fixture.test_cases.find((testCase) => testCase.id === id);
  if (!found) throw new Error(`async_task_evolution.json has no case '${id}'`);
  return found;
}

const idleExecutor: ExecutorProtocol = {
  callAsync(): Promise<Record<string, unknown>> {
    return Promise.resolve({});
  },
};

function taskInfoFromFixture(spec: Record<string, any>): TaskInfo {
  return {
    taskId: String(spec['task_id']),
    moduleId: String(spec['module_id']),
    ownerCallerId: null,
    status: spec['status'] as TaskStatus,
    submittedAt: Number(spec['submitted_at'] ?? 0),
    startedAt: (spec['started_at'] as number | null) ?? null,
    completedAt: (spec['completed_at'] as number | null) ?? null,
    result: (spec['result'] as Record<string, unknown> | null) ?? null,
    error: (spec['error'] as string | null) ?? null,
    retryCount: Number(spec['retry_count'] ?? 0),
    maxRetries: Number(spec['max_retries'] ?? 0),
  };
}

describe('Conformance: async_task_evolution.json', () => {
  it('in_memory_store_default', () => {
    const testCase = caseFor('in_memory_store_default');
    const manager = new AsyncTaskManager(idleExecutor, {});

    expect(manager.store).toBeInstanceOf(InMemoryTaskStore);
    expect(testCase.expected['store_type']).toBe('InMemoryTaskStore');
  });

  it('custom_store_injected', () => {
    const testCase = caseFor('custom_store_injected');
    const customStore = new class extends InMemoryTaskStore {}();
    const manager = new AsyncTaskManager(idleExecutor, { store: customStore });

    expect(manager.store).toBe(customStore);
    expect(testCase.expected['store_type']).toBe('RedisTaskStore');
  });

  it('task_store_save_and_get', async () => {
    const testCase = caseFor('task_store_save_and_get');
    const store = new InMemoryTaskStore();
    const info = taskInfoFromFixture(testCase.task_info as Record<string, any>);
    await store.save(info);

    const found = await store.get(testCase.lookup_id as string);
    expect(found !== null).toBe(testCase.expected['found']);
    expect(found?.taskId).toBe(testCase.expected['task_id']);
    expect(found?.status).toBe(testCase.expected['status']);
    expect(found?.result).toEqual(testCase.expected['result']);
  });

  it('task_store_list_by_status', async () => {
    const testCase = caseFor('task_store_list_by_status');
    const store = new InMemoryTaskStore();
    for (const spec of testCase.stored_tasks ?? []) await store.save(taskInfoFromFixture(spec));

    const manager = new AsyncTaskManager(idleExecutor, { store });
    const filtered = (await manager.listTasks(testCase.status_filter))
      .map((task) => task.taskId);

    // D-82: insertion order, not lexicographic and not submitted_at order.
    expect(filtered).toEqual(testCase.expected['task_ids']);
    expect(filtered).toHaveLength(testCase.expected['count']);
  });

  function retryConfig(testCase: EvolutionCase): TaskRetryConfig {
    const config = testCase.retry_config;
    if (!config) throw new Error(`Missing retry config: ${testCase.id}`);
    return new TaskRetryConfig({
      maxRetries: config.max_retries,
      retryDelayMs: config.retry_delay_ms,
      backoffMultiplier: config.backoff_multiplier,
      maxRetryDelayMs: config.max_retry_delay_ms,
    });
  }

  it('retry_scheduled_on_failure', async () => {
    const testCase = caseFor('retry_scheduled_on_failure');
    const retry = retryConfig(testCase);
    vi.useFakeTimers();
    const execute = vi.fn()
      .mockRejectedValueOnce(new ModuleError('MODULE_UNAVAILABLE', 'Unavailable', {
        execution_state: 'not_executed',
      }, undefined, undefined, true))
      .mockResolvedValue({});
    const manager = new AsyncTaskManager({ callAsync: execute });
    try {
      const task = await manager.submit('worker.flaky_job', {}, { retry });
      await vi.advanceTimersByTimeAsync(0);
      expect(await manager.getStatus(task)).toMatchObject({
        status: testCase.expected['status_after_first_failure'],
        retryCount: testCase.expected['retry_count_after_first_failure'],
      });
      const delayMs = testCase.expected['next_retry_delay_ms'] as number;
      await vi.advanceTimersByTimeAsync(delayMs - 1);
      expect(execute).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(execute).toHaveBeenCalledTimes(2);
      expect((await manager.getStatus(task))?.status).toBe(TaskStatus.COMPLETED);
    } finally {
      await manager.shutdown();
      vi.useRealTimers();
    }
  });

  it('backoff_multiplier_applied', () => {
    const testCase = caseFor('backoff_multiplier_applied');
    const retry = retryConfig(testCase);
    for (let attempt = 0; attempt < Object.keys(testCase.expected).length; attempt++) {
      expect(retry.computeDelayMs(attempt)).toBe(testCase.expected[`attempt_${attempt}_delay_ms`]);
    }
  });

  it('max_retries_exhausted_becomes_failed', async () => {
    const testCase = caseFor('max_retries_exhausted_becomes_failed');
    const retry = retryConfig(testCase);
    vi.useFakeTimers();
    const execute = vi.fn().mockRejectedValue(new ModuleError('MODULE_UNAVAILABLE', 'Still unavailable', {
      execution_state: 'not_executed',
    }, undefined, undefined, true));
    const manager = new AsyncTaskManager({ callAsync: execute });
    try {
      const task = await manager.submit('worker.always_fails', {}, { retry });
      await vi.runAllTimersAsync();
      const final = await manager.getStatus(task);
      expect(final?.status).toBe(testCase.expected['final_status']);
      expect(final?.retryCount).toBe(testCase.expected['retry_count']);
      expect(Boolean(final?.error)).toBe(testCase.expected['error_populated']);
      expect(execute).toHaveBeenCalledTimes(1 + retry.maxRetries);
    } finally {
      await manager.shutdown();
      vi.useRealTimers();
    }
  });

  it('reaper_disabled_by_default', async () => {
    const testCase = caseFor('reaper_disabled_by_default');
    vi.useFakeTimers({ now: (testCase.now_timestamp ?? 0) * 1000 });
    try {
      const manager = new AsyncTaskManager(idleExecutor);
      const records = testCase.stored_expired_tasks ?? [];
      for (const record of records) await manager.store.save(taskInfoFromFixture(record));
      expect(vi.getTimerCount() > 0).toBe(testCase.expected['reaper_running']);
      await vi.advanceTimersByTimeAsync(300_000);
      expect((await manager.getStatus(String(records[0]?.['task_id']))) !== null)
        .toBe(testCase.expected['expired_task_still_present']);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['reaper_deletes_expired_tasks', 'reaper_skips_running_tasks'])('%s', async (id) => {
    const testCase = caseFor(id);
    const config = testCase.config?.reaper;
    if (!config || testCase.now_timestamp === undefined) throw new Error(`Incomplete reaper fixture: ${id}`);
    // Run the first scheduled sweep at the fixture's exact cutoff timestamp.
    vi.useFakeTimers({ now: testCase.now_timestamp * 1000 - config.sweep_interval_ms });
    const manager = new AsyncTaskManager(idleExecutor);
    try {
      for (const record of testCase.stored_tasks ?? []) await manager.store.save(taskInfoFromFixture(record));
      const initialIds = (await manager.listTasks()).map((record) => record.taskId);
      await manager.startReaper({ ttlSeconds: config.ttl_seconds, sweepIntervalMs: config.sweep_interval_ms });
      await vi.advanceTimersByTimeAsync(config.sweep_interval_ms);
      const remaining = (await manager.listTasks()).map((task) => task.taskId);
      expect(remaining).toEqual(testCase.expected['remaining_task_ids']);
      expect(initialIds.filter((taskId) => !remaining.includes(taskId))).toEqual(testCase.expected['deleted_task_ids']);
      await manager.shutdown();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      await manager.shutdown();
      vi.useRealTimers();
    }
  });

  it('drives every fixture case', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'backoff_multiplier_applied',
      'custom_store_injected',
      'in_memory_store_default',
      'max_retries_exhausted_becomes_failed',
      'reaper_deletes_expired_tasks',
      'reaper_disabled_by_default',
      'reaper_skips_running_tasks',
      'retry_scheduled_on_failure',
      'task_store_list_by_status',
      'task_store_save_and_get',
    ]);
  });
});
