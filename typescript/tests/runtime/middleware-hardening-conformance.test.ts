/**
 * Cross-language conformance driver for `middleware_hardening.json` — the
 * CircuitBreaker cases driven via Kit 0.3 Step 8 `CircuitBreakerGuard`.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

import { FakeClock, type AdmissionView, type PermitOutcomeFacts } from 'apcore-js';
import { CircuitBreakerOpenError } from '../../src/runtime/errors.js';
import {
  CircuitBreakerGuard,
  CircuitBreakerState,
  EventEmitter,
  type ApCoreEvent,
} from 'apcore-kit/runtime';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'runtime',
  'middleware_hardening.json',
);

interface HardeningCase {
  readonly id: string;
  readonly description?: string;
  readonly input: Record<string, unknown>;
  readonly expected: Record<string, unknown>;
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly HardeningCase[];
};

function caseFor(id: string): HardeningCase {
  const found = fixture.test_cases.find((testCase) => testCase.id === id);
  if (!found) throw new Error(`middleware_hardening.json has no case '${id}'`);
  return found;
}

function viewFor(moduleId: string, callerId: string): AdmissionView {
  return {
    partitionId: 'default',
    moduleId,
    callerId,
    attemptId: 'att-1',
    generation: 1,
    remainingMs: null,
  };
}

const OK_FACTS: PermitOutcomeFacts = {
  dispatched: true,
  executionState: 'executed',
  moduleOutcome: 'ok',
  commitState: 'not_applicable',
  auditStatus: 'recorded',
  errorCode: null,
  timedOut: false,
  cancelled: false,
};

const ERR_FACTS: PermitOutcomeFacts = {
  dispatched: true,
  executionState: 'executed',
  moduleOutcome: 'error',
  commitState: 'not_applicable',
  auditStatus: 'recorded',
  errorCode: 'MODULE_EXECUTE_ERROR',
  timedOut: false,
  cancelled: false,
};

function driveToOpen(
  breaker: CircuitBreakerGuard,
  moduleId: string,
  callerId: string,
  successes: number,
  errors: number,
) {
  for (let i = 0; i < successes; i += 1) {
    const p = breaker.acquire(viewFor(moduleId, callerId));
    p.recordOutcome(OK_FACTS);
    p.releaseCapacity();
  }
  for (let i = 0; i < errors; i += 1) {
    const p = breaker.acquire(viewFor(moduleId, callerId));
    p.recordOutcome(ERR_FACTS);
    p.releaseCapacity();
  }
}

describe('Conformance: middleware_hardening.json (CircuitBreakerGuard)', () => {
  it('circuit_breaker_opens_at_threshold', async () => {
    const testCase = caseFor('circuit_breaker_opens_at_threshold');
    const input = testCase.input;
    const events: ApCoreEvent[] = [];
    const emitter = new EventEmitter();
    emitter.subscribe({
      subscriberId: 'circuit-event-recorder',
      onEvent: (event) => {
        events.push(event);
      },
    });

    const breaker = new CircuitBreakerGuard({
      openThreshold: input['open_threshold'] as number,
      windowSize: input['window_size'] as number,
      minSamples: input['window_size'] as number,
      emitter,
      clock: new FakeClock(0),
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;

    driveToOpen(
      breaker,
      moduleId,
      callerId,
      input['successes_in_window'] as number,
      input['errors_in_window'] as number,
    );

    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);
    expect(breaker.getState(moduleId, callerId)).toBe(testCase.expected['circuit_state']);
    await emitter.flush();
    expect(events.map((event) => event.eventType)).toContain(testCase.expected['event_emitted']);
  });

  it('circuit_breaker_short_circuits_open', () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const testCase = caseFor('circuit_breaker_short_circuits_open');
    const input = testCase.input;

    const breaker = new CircuitBreakerGuard({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: input['recovery_window_ms'] as number,
      clock: new FakeClock(0),
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;

    driveToOpen(
      breaker,
      moduleId,
      callerId,
      openCase.input['successes_in_window'] as number,
      openCase.input['errors_in_window'] as number,
    );
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);

    let error: unknown = null;
    try {
      breaker.acquire(viewFor(moduleId, callerId));
    } catch (thrown) {
      error = thrown;
    }

    expect(testCase.expected['module_reached']).toBe(false);
    expect(error).toBeInstanceOf(CircuitBreakerOpenError);
    expect((error as CircuitBreakerOpenError).code).toBe(testCase.expected['error_code']);
  });

  it('circuit_breaker_half_open_probe', () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const testCase = caseFor('circuit_breaker_half_open_probe');
    const input = testCase.input;
    const clock = new FakeClock(0);

    const breaker = new CircuitBreakerGuard({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: input['recovery_window_ms'] as number,
      clock,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;

    driveToOpen(
      breaker,
      moduleId,
      callerId,
      openCase.input['successes_in_window'] as number,
      openCase.input['errors_in_window'] as number,
    );
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);

    clock.advance(input['ms_since_opened'] as number);
    expect(breaker.getState(moduleId, callerId)).toBe(testCase.expected['circuit_state']);
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.HALF_OPEN);

    const probe = breaker.acquire(viewFor(moduleId, callerId));
    expect(() => breaker.acquire(viewFor(moduleId, callerId))).toThrow(CircuitBreakerOpenError);
    expect(testCase.expected['max_concurrent_probes']).toBe(1);
    probe.releaseCapacity();
  });

  it('circuit_breaker_closes_on_success', async () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const halfOpenCase = caseFor('circuit_breaker_half_open_probe');
    const testCase = caseFor('circuit_breaker_closes_on_success');
    const input = testCase.input;
    const clock = new FakeClock(0);
    const events: ApCoreEvent[] = [];
    const emitter = new EventEmitter();
    emitter.subscribe({
      subscriberId: 'circuit-event-recorder',
      onEvent: (event) => {
        events.push(event);
      },
    });

    const breaker = new CircuitBreakerGuard({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: halfOpenCase.input['recovery_window_ms'] as number,
      emitter,
      clock,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;

    driveToOpen(
      breaker,
      moduleId,
      callerId,
      openCase.input['successes_in_window'] as number,
      openCase.input['errors_in_window'] as number,
    );

    clock.advance(halfOpenCase.input['ms_since_opened'] as number);
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.HALF_OPEN);
    const probe = breaker.acquire(viewFor(moduleId, callerId));
    expect(input['probe_result']).toBe('success');
    probe.recordOutcome(OK_FACTS);
    probe.releaseCapacity();

    expect(breaker.getState(moduleId, callerId)).toBe(testCase.expected['circuit_state']);
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.CLOSED);
    await emitter.flush();
    expect(events.map((event) => event.eventType)).toContain(testCase.expected['event_emitted']);
  });

  it('drives every CircuitBreaker case in the fixture', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'circuit_breaker_closes_on_success',
      'circuit_breaker_half_open_probe',
      'circuit_breaker_opens_at_threshold',
      'circuit_breaker_short_circuits_open',
    ]);
  });
});
