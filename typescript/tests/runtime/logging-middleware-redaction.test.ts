/**
 * PROTOCOL_SPEC 10.6.1 "Where the rules apply", requirement 5 (D-131).
 *
 * LoggingObserver MUST log redacted inputs/outputs provided by Core's capture
 * point, never raw unredacted arguments.
 */

import { describe, expect, it } from 'vitest';
import { AllowAllAuthorizer, Executor, InMemoryAuditSink, REDACTED_VALUE, Registry } from 'apcore-js';
import { ContextLogger, LoggingObserver } from 'apcore-kit/ops';

const INPUT_SECRET = 'favourite-colour-VALUE-1234';
const OUTPUT_SECRET = 'shoe-size-VALUE-5678';

async function registry(): Promise<Registry> {
  const reg = new Registry();
  await reg.register('demo.sensitive', {
    description: 'module with x-sensitive input and output fields',
    inputSchema: {
      type: 'object',
      properties: {
        favourite_colour: { type: 'string', 'x-sensitive': true },
        visible: { type: 'string' },
      },
    },
    outputSchema: {
      type: 'object',
      properties: {
        shoe_size: { type: 'string', 'x-sensitive': true },
        visible: { type: 'string' },
      },
    },
    execute: () => ({ shoe_size: OUTPUT_SECRET, visible: 'out-plain' }),
  });
  return reg;
}

function captureLogger(): { logger: ContextLogger; lines: string[] } {
  const lines: string[] = [];
  const logger = new ContextLogger({ name: 'runtime-test', output: { write: (s: string) => lines.push(s) } });
  return { logger, lines };
}

const INPUTS = { favourite_colour: INPUT_SECRET, visible: 'in-plain' };

describe('D-131: built-in logging observer logs the captured (redacted) values', () => {
  it('LoggingMiddleware redacts x-sensitive input and output with no RedactionConfig', async () => {
    const { logger, lines } = captureLogger();
    const executor = new Executor({
      registry: await registry(),
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [new LoggingObserver({ logger })],
    });

    await executor.call('demo.sensitive', { ...INPUTS });

    const text = lines.join('\n');
    expect(text).not.toContain(INPUT_SECRET);
    expect(text).not.toContain(OUTPUT_SECRET);
    expect(text).toContain(REDACTED_VALUE);
    expect(text).toContain('in-plain');
    expect(text).toContain('out-plain');
  });

  it('LoggingObserver logs the redacted inputs on module error', async () => {
    const reg = new Registry();
    await reg.register('demo.failing', {
      description: 'fails after input capture',
      inputSchema: {
        type: 'object',
        properties: { favourite_colour: { type: 'string', 'x-sensitive': true } },
      },
      outputSchema: { type: 'object' },
      execute: () => {
        throw new Error('boom');
      },
    });
    const { logger, lines } = captureLogger();
    const executor = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [new LoggingObserver({ logger })],
    });

    await expect(executor.call('demo.failing', { favourite_colour: INPUT_SECRET })).rejects.toThrow();

    const text = lines.join('\n');
    expect(text).toContain('ERROR');
    expect(text).not.toContain(INPUT_SECRET);
  });

  it('never logs raw arguments when no redacted capture values exist', () => {
    const { logger, lines } = captureLogger();
    const observer = new LoggingObserver({ logger });
    observer.observe({
      moduleId: 'demo.sensitive',
      moduleOutcome: 'ok',
      errorCode: null,
      durationMs: 1,
      redactedInputs: null,
      redactedOutput: null,
    });

    const text = lines.join('\n');
    expect(lines.length).toBe(1);
    expect(text).not.toContain(INPUT_SECRET);
    expect(text).not.toContain(OUTPUT_SECRET);
  });

  it('a module with no output schema still has its output redacted by the configured rules', async () => {
    const reg = new Registry();
    const module = {
      description: 'Redaction fallback fixture',
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({ password: 'hunter2-VALUE', visible: 'out-plain' }),
    };
    await reg.register('demo.schemaless', module);
    Reflect.deleteProperty(module, 'outputSchema');
    const { logger, lines } = captureLogger();
    const executor = new Executor({
      registry: reg,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [new LoggingObserver({ logger })],
    });

    await executor.call('demo.schemaless', { password: 'in-hunter2-VALUE' });

    const text = lines.join('\n');
    expect(text).not.toContain('hunter2-VALUE');
    expect(text).toContain('out-plain');
  });
});
