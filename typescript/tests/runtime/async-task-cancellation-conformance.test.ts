/**
 * Cross-language conformance driver for `async_task_cancellation.json`
 * (A-D-003 typed TASK_LIMIT_EXCEEDED / A-D-004 cancel-during-backoff).
 *
 * Kit's TypeScript `AsyncTaskManager` exposes `maxConcurrent` capacity
 * accounting, so the capacity case is driven directly against the fixture's
 * `max_concurrent` value. It has no async retry/backoff policy at all, so the
 * second fixture case cannot be driven by Kit semantics; that gap is recorded
 * as a skipped case with its exact missing feature rather than replaced by an
 * assertion over a test-local retry loop.
 */

import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { TaskLimitExceededError } from 'apcore-js';
import {
  AsyncTaskManager,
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
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly CancellationCase[];
};

function caseFor(id: string): CancellationCase {
  const found = fixture.test_cases.find((testCase) => testCase.id === id);
  if (!found) throw new Error(`async_task_cancellation.json has no case '${id}'`);
  return found;
}

/** Occupies its slot forever; an unresolved promise keeps no timer alive. */
const blockingExecutor: ExecutorProtocol = {
  callAsync(): Promise<Record<string, unknown>> {
    return new Promise(() => undefined);
  },
};

describe('Conformance: async_task_cancellation.json', () => {
  it('submit_over_capacity_raises_task_limit_exceeded', async () => {
    const testCase = caseFor('submit_over_capacity_raises_task_limit_exceeded');
    // Kit's AsyncTaskManager has no separate `maxTasks` option; its capacity
    // gate is `maxConcurrent`. The fixture sets both to 1, so this drives the
    // same boundary and the same typed error.
    const manager = new AsyncTaskManager(blockingExecutor, {
      maxConcurrent: testCase.max_concurrent,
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
    expect(manager.getStatus(first)?.status).toBe('running');

    // Stop the transient task so its token does not leak into the next test.
    manager.cancel(first);
  });

  it.skip(
    'cancel_during_backoff_stops_further_retries :: requires AsyncTaskManager retry/backoff ' +
      '(retry_policy / AsyncRetryConfig), which apcore-kit/runtime TypeScript does not implement',
    () => undefined,
  );

  it('drives every case or records why it cannot', () => {
    const driven = new Set(['submit_over_capacity_raises_task_limit_exceeded']);
    const unsupported = new Set(['cancel_during_backoff_stops_further_retries']);
    const fixtureIds = fixture.test_cases.map((testCase) => testCase.id).sort();
    expect([...driven, ...unsupported].sort()).toEqual(fixtureIds);
  });
});
