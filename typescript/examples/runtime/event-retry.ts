import { EventEmitter, type ApCoreEvent, type EventSubscriber } from 'apcore-kit/runtime';

const dlq: Array<{ event: ApCoreEvent; error: string; attempts: number }> = [];

class FlakySubscriber implements EventSubscriber {
  readonly subscriberId = 'flaky-demo';
  readonly retry = { maxAttempts: 3, initialBackoffMs: 10, maxBackoffMs: 100 };
  private _calls = 0;

  // eslint-disable-next-line @typescript-eslint/no-unused-vars
  async onEvent(_event: ApCoreEvent): Promise<void> {
    this._calls++;
    throw new Error(`Synthetic failure (attempt ${this._calls})`);
  }

  onFailure(event: ApCoreEvent, error: unknown, attemptCount: number): void {
    const message = error instanceof Error ? error.message : String(error);
    dlq.push({ event, error: message, attempts: attemptCount });
  }
}

const emitter = new EventEmitter();
emitter.subscribe(new FlakySubscriber());
emitter.emit({
  eventType: 'demo.heartbeat',
  moduleId: 'demo',
  timestamp: new Date().toISOString(),
  severity: 'info',
  data: { tick: 1 },
});
await emitter.shutdown();
console.log('DLQ entries:', dlq.length, '— last:', dlq[0]?.error, `(attempts=${dlq[0]?.attempts})`);
