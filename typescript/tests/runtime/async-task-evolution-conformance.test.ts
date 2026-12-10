/**
 * Cross-language conformance driver for `async_task_evolution.json`.
 *
 * The fixture covers three independent evolutions: a pluggable TaskStore,
 * retry with configurable backoff, and a TTL reaper. Kit's TypeScript
 * `AsyncTaskManager` ships the store seam only. The four store cases are
 * driven against that seam; the retry/backoff and reaper cases are listed as
 * unsupported with the exact missing feature instead of being approximated by
 * test-local code.
 */

import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  AsyncTaskManager,
  InMemoryTaskStore,
  TaskStatus,
  type ExecutorProtocol,
  type TaskInfo,
  type TaskStore,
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

function iso(seconds: unknown): string | null {
  return typeof seconds === 'number' ? new Date(seconds * 1000).toISOString() : null;
}

/**
 * Project the fixture's TaskInfo shape onto Kit's. The fixture uses numeric
 * epoch seconds and `retry_count` / `max_retries`; Kit's runtime record uses
 * ISO timestamps and no retry accounting.
 */
function taskInfoFromFixture(spec: Record<string, any>): TaskInfo {
  return {
    taskId: String(spec['task_id']),
    moduleId: String(spec['module_id']),
    ownerCallerId: null,
    status: spec['status'] as TaskStatus,
    createdAt: iso(spec['submitted_at']) ?? new Date(0).toISOString(),
    startedAt: iso(spec['started_at']),
    completedAt: iso(spec['completed_at']),
    result: (spec['result'] as Record<string, unknown> | null) ?? null,
    error: (spec['error'] as string | null) ?? null,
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
    const records = new Map<string, TaskInfo>();
    const customStore: TaskStore = {
      set: (task) => {
        records.set(task.taskId, task);
      },
      get: (taskId) => records.get(taskId),
      delete: (taskId) => records.delete(taskId),
      values: () => records.values(),
    };
    const manager = new AsyncTaskManager(idleExecutor, { store: customStore });

    expect(manager.store).toBe(customStore);
    expect(testCase.expected['store_type']).toBe('RedisTaskStore');
  });

  it('task_store_save_and_get', () => {
    const testCase = caseFor('task_store_save_and_get');
    const store = new InMemoryTaskStore();
    const info = taskInfoFromFixture(testCase.task_info as Record<string, any>);
    store.set(info);

    const found = store.get(testCase.lookup_id as string);
    expect(found).toBeDefined();
    expect(found?.taskId).toBe(testCase.expected['task_id']);
    expect(found?.status).toBe(testCase.expected['status']);
    expect(found?.result).toEqual(testCase.expected['result']);
  });

  it('task_store_list_by_status', () => {
    const testCase = caseFor('task_store_list_by_status');
    const store = new InMemoryTaskStore();
    for (const spec of testCase.stored_tasks ?? []) store.set(taskInfoFromFixture(spec));

    const filtered = [...store.values()]
      .filter((task) => task.status === testCase.status_filter)
      .map((task) => task.taskId);

    // D-82: insertion order, not lexicographic and not submitted_at order.
    expect(filtered).toEqual(testCase.expected['task_ids']);
    expect(filtered).toHaveLength(testCase.expected['count']);
  });

  it.skip(
    'retry_scheduled_on_failure :: requires AsyncTaskManager retry scheduling ' +
      '(retry_policy / AsyncRetryConfig), which apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it.skip(
    'backoff_multiplier_applied :: requires AsyncRetryConfig.compute_delay_ms, which ' +
      'apcore-kit/runtime TypeScript does not export',
    () => undefined,
  );

  it.skip(
    'max_retries_exhausted_becomes_failed :: requires AsyncTaskManager retry accounting ' +
      '(retry_count / max_retries), which apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it.skip(
    'reaper_disabled_by_default :: requires AsyncTaskManager reaper configuration ' +
      '(reaper.enabled / ttl_seconds / sweep_interval_ms), which apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it.skip(
    'reaper_deletes_expired_tasks :: requires AsyncTaskManager TTL reaper sweep, which ' +
      'apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it.skip(
    'reaper_skips_running_tasks :: requires AsyncTaskManager TTL reaper sweep, which ' +
      'apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it('drives every store case or records why the others cannot be driven', () => {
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
