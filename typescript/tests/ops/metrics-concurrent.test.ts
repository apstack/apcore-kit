import { Type } from '@sinclair/typebox';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { APCore, AllowAllAuthorizer, Context, InMemoryAuditSink } from 'apcore-js';
import { MetricsCollector, MetricsObserver } from 'apcore-kit/ops';

function signal(): { ready: Promise<void>; send: () => void } {
  let send!: () => void;
  const ready = new Promise<void>((resolve) => { send = resolve; });
  return { ready, send };
}

describe('metrics for concurrent module calls', () => {
  afterEach(() => { vi.restoreAllMocks(); });

  it.each([['a', 15, 20], ['b', 25, 10]] as const)(
    'attributes durations to the right module when %s completes first',
    async (first, durationA, durationB) => {
      const epoch = Date.now();
      let clock = 100;
      vi.spyOn(Date, 'now').mockImplementation(() => epoch + clock);
      vi.spyOn(performance, 'now').mockImplementation(() => clock);
      const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
      const metrics = new MetricsCollector();
      client.addOutcomeObserver(new MetricsObserver(metrics));
      const sibling = { a: { started: signal(), release: signal() }, b: { started: signal(), release: signal() } };
      const schema = Type.Object({});
      for (const name of ['a', 'b'] as const) {
        await client.module({
          id: `demo.${name}`,
          description: `Wait for sibling ${name}`,
          inputSchema: schema,
          outputSchema: schema,
          execute: async () => {
            sibling[name].started.send();
            await sibling[name].release.ready;
            return {};
          },
        }).registration;
      }
      await client.module({
        id: 'demo.parent',
        description: 'Launch two siblings',
        inputSchema: schema,
        outputSchema: schema,
        execute: async (_inputs, context) => {
          const a = client.call('demo.a', {}, context);
          await sibling.a.started.ready;
          clock = 105;
          const b = client.call('demo.b', {}, context);
          await sibling.b.started.ready;
          const calls = { a, b };
          const second = first === 'a' ? 'b' : 'a';
          clock = 115;
          sibling[first].release.send();
          await calls[first];
          clock = 125;
          sibling[second].release.send();
          await calls[second];
          return {};
        },
      }).registration;

      await client.call('demo.parent', {}, Context.create());

      expect(metrics.getAvgLatencyMs('demo.a')).toBeCloseTo(durationA);
      expect(metrics.getAvgLatencyMs('demo.b')).toBeCloseTo(durationB);
      expect(metrics.getCallCounts('demo.a')).toEqual({ total: 1, errors: 0 });
      expect(metrics.getCallCounts('demo.b')).toEqual({ total: 1, errors: 0 });
    },
  );
});
