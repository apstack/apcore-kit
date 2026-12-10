/**
 * Cross-language conformance driver for `event_delivery_semantics.json`.
 *
 * The fixture was narrowed to in-memory subscribers for Kit 0.3, which is all
 * `apcore-kit/runtime` ships. It asserts three things: the unified retry config
 * is honoured on the delivery path, permanent failure emits the normative
 * `apcore.event.delivery_failed` event, and the DLQ event itself is never
 * retried.
 *
 * KNOWN KIT GAP (reported, not papered over): `EventEmitter._deliverSingleNoRetry`
 * discards a failing DLQ subscriber without logging. The fixture's
 * `error_log_count: 1` therefore cannot be asserted here; an `it.todo` below
 * records the missing contract so it stays visible rather than being silently
 * dropped.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

import {
  EventEmitter,
  type ApCoreEvent,
  type EventSubscriber,
  type EventRetryConfig,
} from 'apcore-kit/runtime';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'runtime',
  'event_delivery_semantics.json',
);

interface DeliveryCase {
  readonly id: string;
  readonly description?: string;
  readonly setup: Record<string, any>;
  readonly trigger: { event: { name: string; payload: Record<string, unknown> } };
  readonly expected: Record<string, any>;
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly DeliveryCase[];
};

function caseFor(id: string): DeliveryCase {
  const found = fixture.test_cases.find((testCase) => testCase.id === id);
  if (!found) throw new Error(`event_delivery_semantics.json has no case '${id}'`);
  return found;
}

const DLQ_EVENT_TYPE = 'apcore.event.delivery_failed';

function makeEvent(name: string, payload: Record<string, unknown>): ApCoreEvent {
  return Object.freeze({
    eventType: name,
    moduleId: null,
    timestamp: new Date().toISOString(),
    severity: 'info',
    data: Object.freeze({ ...payload }),
  });
}

function retryConfig(config: Record<string, unknown> | undefined): Partial<EventRetryConfig> {
  return {
    maxAttempts: config?.['max_attempts'] as number | undefined,
    initialBackoffMs: config?.['initial_backoff_ms'] as number | undefined,
    maxBackoffMs: config?.['max_backoff_ms'] as number | undefined,
    backoffMultiplier: config?.['backoff_multiplier'] as number | undefined,
  };
}

class CountingSubscriber implements EventSubscriber {
  readonly subscriberId: string;
  readonly subscriberType: string;
  readonly eventPattern = '*';
  readonly retry: Partial<EventRetryConfig>;
  readonly attemptTimes: number[] = [];
  private calls = 0;

  constructor(
    subscriberId: string,
    subscriberType: string,
    retry: Partial<EventRetryConfig>,
    private readonly failAttempts: 'all' | readonly number[],
  ) {
    this.subscriberId = subscriberId;
    this.subscriberType = subscriberType;
    this.retry = retry;
  }

  get callCount(): number {
    return this.calls;
  }

  onEvent(): void {
    this.calls += 1;
    this.attemptTimes.push(performance.now());
    if (this.failAttempts === 'all') {
      throw new Error(`permanent failure on attempt ${this.calls}`);
    }
    if (this.failAttempts.includes(this.calls)) {
      throw new Error(`transient failure on attempt ${this.calls}`);
    }
  }
}

class DlqRecorder implements EventSubscriber {
  readonly subscriberId = 'dlq-conformance-recorder';
  readonly eventPattern = DLQ_EVENT_TYPE;
  readonly received: ApCoreEvent[] = [];

  onEvent(event: ApCoreEvent): void {
    this.received.push(event);
  }
}

describe('Conformance: event_delivery_semantics.json', () => {
  it('retry_succeeds_before_exhaustion', async () => {
    const testCase = caseFor('retry_succeeds_before_exhaustion');
    const setup = testCase.setup['subscriber'];
    const expected = testCase.expected;

    const emitter = new EventEmitter();
    const dlq = new DlqRecorder();
    emitter.subscribe(dlq);
    const subscriber = new CountingSubscriber(
      setup['id'],
      setup['type'],
      retryConfig(setup['retry']),
      setup['fail_attempts'],
    );
    emitter.subscribe(subscriber);

    emitter.emit(makeEvent(testCase.trigger.event.name, testCase.trigger.event.payload));
    await emitter.flush();

    expect(subscriber.callCount).toBe(expected['attempt_count']);
    expect(dlq.received.length > 0).toBe(expected['dlq_event_emitted']);

    // Backoff is observable only on the wall clock. The lower bound is exact
    // (a timer never fires early); the upper bound is loose enough for a busy
    // CI machine. Removing the delay collapses both gaps to ~0.
    const declared = expected['backoff_delays_ms'] as number[];
    const gaps = subscriber.attemptTimes
      .slice(1)
      .map((time, index) => time - subscriber.attemptTimes[index]);
    expect(gaps).toHaveLength(declared.length);
    declared.forEach((delay, index) => {
      expect(gaps[index]).toBeGreaterThanOrEqual(delay - 1);
      expect(gaps[index]).toBeLessThan(delay + 500);
    });
    if (declared.length > 1) {
      expect(gaps[1] / gaps[0]).toBeGreaterThan(
        (setup['retry']['backoff_multiplier'] as number) * 0.6,
      );
    }
  });

  it('permanent_failure_emits_dlq_event', async () => {
    const testCase = caseFor('permanent_failure_emits_dlq_event');
    const setup = testCase.setup['subscriber'];
    const expected = testCase.expected;

    const emitter = new EventEmitter();
    const dlq = new DlqRecorder();
    emitter.subscribe(dlq);
    const subscriber = new CountingSubscriber(
      setup['id'],
      setup['type'],
      retryConfig(setup['retry']),
      setup['fail_attempts'],
    );
    emitter.subscribe(subscriber);

    emitter.emit(makeEvent(testCase.trigger.event.name, testCase.trigger.event.payload));
    await emitter.flush();

    expect(subscriber.callCount).toBe(expected['attempt_count']);
    expect(dlq.received.length > 0).toBe(expected['dlq_event_emitted']);

    const expectedDlq = expected['dlq_event'];
    const event = dlq.received[0];
    expect(event.eventType).toBe(expectedDlq['event_type']);
    expect(event.data['subscriber_type']).toBe(expectedDlq['data_contains']['subscriber_type']);
    expect(event.data['subscriber_id']).toBe(expectedDlq['data_contains']['subscriber_id']);
    expect(event.data['attempt_count']).toBe(expectedDlq['data_contains']['attempt_count']);
    expect((event.data['original_event'] as Record<string, unknown>)['name']).toBe(
      expectedDlq['data_contains']['original_event']['name'],
    );
    for (const key of expectedDlq['data_required_keys'] as string[]) {
      expect(event.data).toHaveProperty(key);
    }
  });

  it('dlq_event_subscriber_failure_is_not_retried', async () => {
    const testCase = caseFor('dlq_event_subscriber_failure_is_not_retried');
    const primaryCfg = testCase.setup['primary_subscriber'];
    const dlqCfg = testCase.setup['dlq_subscriber'];
    const expected = testCase.expected;

    const emitter = new EventEmitter();
    const recorder = new DlqRecorder();
    emitter.subscribe(recorder);

    const primary = new CountingSubscriber(
      primaryCfg['id'],
      primaryCfg['type'],
      retryConfig(primaryCfg['retry']),
      primaryCfg['fail_attempts'],
    );
    emitter.subscribe(primary);

    let brokenDlqCalls = 0;
    emitter.subscribe({
      subscriberId: dlqCfg['id'],
      subscriberType: dlqCfg['type'],
      eventPattern: dlqCfg['event_pattern'],
      retry: retryConfig(dlqCfg['retry']),
      onEvent: () => {
        brokenDlqCalls += 1;
        throw new Error('the DLQ subscriber is broken too');
      },
    });

    emitter.emit(makeEvent(testCase.trigger.event.name, testCase.trigger.event.payload));
    await emitter.flush();

    expect(primary.callCount).toBe(expected['primary_attempt_count']);
    expect(recorder.received.length > 0).toBe(expected['dlq_event_emitted']);
    // The DLQ event is delivered once regardless of the DLQ subscriber's own
    // retry policy; otherwise a broken sink becomes an infinite loop.
    expect(brokenDlqCalls).toBe(expected['dlq_subscriber_attempt_count']);

    const secondOrder = recorder.received.filter(
      (event) => event.data['subscriber_id'] === dlqCfg['id'],
    );
    expect(secondOrder.length > 0).toBe(expected['second_order_dlq_event_emitted']);

    // `expected.error_log_count` is intentionally not asserted: Kit's
    // EventEmitter swallows this error without logging it. See the `it.todo`
    // below and the report accompanying this change.
  });

  it('subscriber_id_sdk_generated_when_omitted', async () => {
    const testCase = caseFor('subscriber_id_sdk_generated_when_omitted');
    const expected = testCase.expected;

    const emitter = new EventEmitter();
    const recorder = new DlqRecorder();
    emitter.subscribe(recorder);

    for (const setup of testCase.setup['subscribers'] as Array<Record<string, unknown>>) {
      emitter.subscribe({
        subscriberType: setup['type'] as string,
        retry: retryConfig(setup['retry'] as Record<string, unknown> | undefined),
        onEvent: () => {
          throw new Error('unidentified subscriber always fails');
        },
      });
    }

    emitter.emit(makeEvent(testCase.trigger.event.name, testCase.trigger.event.payload));
    await emitter.flush();

    expect(recorder.received).toHaveLength(expected['dlq_events_emitted']);
    const ids = recorder.received.map((event) => String(event.data['subscriber_id']));
    expect(new Set(ids).size).toBe(ids.length);
    expect(expected['subscriber_ids_distinct']).toBe(true);
  });

  it.todo(
    'dlq_event_subscriber_failure_is_not_retried :: logs the discarded DLQ error once ' +
      '(fixture error_log_count=1); apcore-kit/runtime EventEmitter currently discards it silently',
  );

  it('drives every case in the canonical fixture', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'dlq_event_subscriber_failure_is_not_retried',
      'permanent_failure_emits_dlq_event',
      'retry_succeeds_before_exhaustion',
      'subscriber_id_sdk_generated_when_omitted',
    ]);
  });
});
