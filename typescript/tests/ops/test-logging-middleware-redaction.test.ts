/**
 * PROTOCOL_SPEC 10.6.1 "Where the rules apply", requirement 5 (D-131).
 *
 * A logging middleware shipped by the SDK MUST log `context.redactedInputs` /
 * `context.redactedOutput`, never the raw `inputs` / `output` it is handed, and
 * a field marked `x-sensitive` MUST NOT appear unredacted whether or not a
 * redaction configuration was supplied.
 *
 * The field names below are chosen to match NO default `sensitive_keys`
 * pattern, so the only rule that can redact them is `x-sensitive` — the one
 * rule the logger's own key-based pass cannot apply.
 */

import { describe, expect, it } from 'vitest';

import { NoopAuditSink, Context } from 'apcore-js';
import { AllowAllAuthorizer, Executor, InMemoryAuditSink, REDACTED_VALUE } from 'apcore-js';
import { ContextLogger, ObsLoggingMiddleware } from 'apcore-kit/ops';
import { Registry } from 'apcore-js';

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

function captureObsLogger(): { logger: ContextLogger; lines: string[] } {
  const lines: string[] = [];
  const logger = new ContextLogger({ name: 'test', output: { write: (s: string) => lines.push(s) } });
  return { logger, lines };
}

const INPUTS = { favourite_colour: INPUT_SECRET, visible: 'in-plain' };

describe('D-131: built-in logging middleware logs the captured (redacted) values', () => {
  it('ObsLoggingMiddleware redacts x-sensitive input and output with no RedactionConfig', async () => {
    const { logger, lines } = captureObsLogger();
    const executor = new Executor({ registry: await registry(), authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink() });
    executor.use(new ObsLoggingMiddleware({ logger }));

    await executor.call('demo.sensitive', { ...INPUTS });

    const text = lines.join('\n');
    expect(lines.length).toBeGreaterThanOrEqual(1);
    expect(text).not.toContain(INPUT_SECRET);
    expect(text).not.toContain(OUTPUT_SECRET);
    expect(text).toContain(REDACTED_VALUE);
    // The non-sensitive fields are still logged, so the record is not simply empty.
    expect(text).toContain('in-plain');
    expect(text).toContain('out-plain');
  });

  it('logs captured input and output when governed execution only invokes outcome observers', async () => {
    const { logger, lines } = captureObsLogger();
    const executor = new Executor({
      registry: await registry(),
      governed: true,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      middlewares: [new ObsLoggingMiddleware({ logger })],
    });

    await executor.call('demo.sensitive', { ...INPUTS });

    expect(lines).toHaveLength(1);
    expect(JSON.parse(lines[0]).extra).toMatchObject({
      inputs: { favourite_colour: REDACTED_VALUE, visible: 'in-plain' },
      output: { shoe_size: REDACTED_VALUE, visible: 'out-plain' },
      duration_ms: expect.any(Number),
    });
  });

  it('omits raw inputs and outputs outside the capture pipeline', () => {
    const { logger, lines } = captureObsLogger();
    const middleware = new ObsLoggingMiddleware({ logger });
    const context = Context.create();
    middleware.before('demo.sensitive', { ...INPUTS }, context);
    middleware.after('demo.sensitive', { ...INPUTS }, { shoe_size: OUTPUT_SECRET }, context);
    expect(lines.join('\n')).not.toContain(INPUT_SECRET);
    expect(lines.join('\n')).not.toContain(OUTPUT_SECRET);
  });
});
