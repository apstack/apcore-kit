/**
 * Cross-language conformance driver for `middleware_hardening.json` — the
 * CircuitBreaker cases split into the Kit runtime corpus.
 *
 * The fixture's `driver_contract.assert_the_wire_code` says the contract is the
 * `CIRCUIT_BREAKER_OPEN` code, not a class name: Rust models these as
 * `ErrorCode` variants. The TypeScript driver therefore asserts the code while
 * also checking the instance the Kit runtime happens to expose.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

import {
  Context,
} from 'apcore-js';
import { CircuitBreakerOpenError } from '../../src/runtime/errors.js';
import {
  CTX_CIRCUIT_STATE,
  CircuitBreakerMiddleware,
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

function contextFor(callerId: string): Context {
  return new Context('0123456789abcdef0123456789abcdef', callerId);
}

describe('Conformance: middleware_hardening.json (CircuitBreaker)', () => {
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

    const breaker = new CircuitBreakerMiddleware({
      openThreshold: input['open_threshold'] as number,
      windowSize: input['window_size'] as number,
      // The fixture declares 10 samples in the window and 6 errors. Leaving
      // minSamples at its default would open before the window is measured;
      // pin it to the fixture's window so the rate assertion is the one under
      // test.
      minSamples: input['window_size'] as number,
      emitter,
      clock: () => 0,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;
    const ctx = contextFor(callerId);

    const successes = input['successes_in_window'] as number;
    const errors = input['errors_in_window'] as number;
    for (let i = 0; i < successes; i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.after(moduleId, {}, {}, ctx);
    }
    for (let i = 0; i < errors; i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.onError(moduleId, {}, new Error('upstream failure'), ctx);
    }

    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);
    expect(breaker.getState(moduleId, callerId)).toBe(testCase.expected['circuit_state']);
    // Event delivery is queued on the Kit EventEmitter; drain it before the
    // assertion so this is not a check of the queue.
    await emitter.flush();
    expect(events.map((event) => event.eventType)).toContain(testCase.expected['event_emitted']);
  });

  it('circuit_breaker_short_circuits_open', () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const testCase = caseFor('circuit_breaker_short_circuits_open');
    const input = testCase.input;

    const breaker = new CircuitBreakerMiddleware({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: input['recovery_window_ms'] as number,
      clock: () => 0,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;
    const ctx = contextFor(callerId);

    // Drive the circuit to OPEN with the fixture's own threshold.
    for (let i = 0; i < (openCase.input['successes_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.after(moduleId, {}, {}, ctx);
    }
    for (let i = 0; i < (openCase.input['errors_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.onError(moduleId, {}, new Error('upstream failure'), ctx);
    }
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);

    // Well inside the recovery window: the call must be short-circuited before
    // any module code could run.
    const error = (() => {
      try {
        breaker.before(moduleId, {}, ctx);
        return null;
      } catch (thrown) {
        return thrown;
      }
    })();

    expect(testCase.expected['module_reached']).toBe(false);
    expect(error).toBeInstanceOf(CircuitBreakerOpenError);
    expect((error as CircuitBreakerOpenError).code).toBe(testCase.expected['error_code']);
    expect(ctx.data[CTX_CIRCUIT_STATE]).toBe('OPEN');
  });

  it('circuit_breaker_half_open_probe', () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const testCase = caseFor('circuit_breaker_half_open_probe');
    const input = testCase.input;
    let now = 0;

    const breaker = new CircuitBreakerMiddleware({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: input['recovery_window_ms'] as number,
      clock: () => now,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;
    const ctx = contextFor(callerId);

    for (let i = 0; i < (openCase.input['successes_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.after(moduleId, {}, {}, ctx);
    }
    for (let i = 0; i < (openCase.input['errors_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.onError(moduleId, {}, new Error('upstream failure'), ctx);
    }
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.OPEN);

    now = input['ms_since_opened'] as number;
    expect(breaker.getState(moduleId, callerId)).toBe(testCase.expected['circuit_state']);
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.HALF_OPEN);

    // Exactly one probe is admitted. A second call while that probe is still in
    // flight is short-circuited rather than fanning out into the recovering
    // module.
    expect(() => breaker.before(moduleId, {}, ctx)).not.toThrow();
    expect(() => breaker.before(moduleId, {}, ctx)).toThrow(CircuitBreakerOpenError);
    expect(testCase.expected['max_concurrent_probes']).toBe(1);
  });

  it('circuit_breaker_closes_on_success', async () => {
    const openCase = caseFor('circuit_breaker_opens_at_threshold');
    const halfOpenCase = caseFor('circuit_breaker_half_open_probe');
    const testCase = caseFor('circuit_breaker_closes_on_success');
    const input = testCase.input;
    let now = 0;
    const events: ApCoreEvent[] = [];
    const emitter = new EventEmitter();
    emitter.subscribe({
      subscriberId: 'circuit-event-recorder',
      onEvent: (event) => {
        events.push(event);
      },
    });

    const breaker = new CircuitBreakerMiddleware({
      openThreshold: openCase.input['open_threshold'] as number,
      windowSize: openCase.input['window_size'] as number,
      minSamples: openCase.input['window_size'] as number,
      recoveryWindowMs: halfOpenCase.input['recovery_window_ms'] as number,
      emitter,
      clock: () => now,
    });
    const moduleId = input['module_id'] as string;
    const callerId = input['caller_id'] as string;
    const ctx = contextFor(callerId);

    for (let i = 0; i < (openCase.input['successes_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.after(moduleId, {}, {}, ctx);
    }
    for (let i = 0; i < (openCase.input['errors_in_window'] as number); i += 1) {
      breaker.before(moduleId, {}, ctx);
      breaker.onError(moduleId, {}, new Error('upstream failure'), ctx);
    }

    now = halfOpenCase.input['ms_since_opened'] as number;
    expect(breaker.getState(moduleId, callerId)).toBe(CircuitBreakerState.HALF_OPEN);
    breaker.before(moduleId, {}, ctx);
    expect(input['probe_result']).toBe('success');
    breaker.after(moduleId, {}, {}, ctx);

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
