/**
 * The redaction contract at the surface an operator actually configures:
 * `ObsLoggingMiddleware`, end to end, asserting the LOG LINE rather than the
 * helper the log line happens to call.
 *
 * The distinction is the whole point of this file. `RedactionConfig.redact()`
 * was correct for nested objects and (after the array fix) for arrays, and its
 * unit tests were green — while the wiring observability.md documents still
 * wrote secrets to the log, because two different rule sets were applied to two
 * different parts of one record:
 *
 *   - the middleware redacts `inputs` / `output` with the caller's config,
 *     through the FLAT `apply()`;
 *   - `ContextLogger._emit` then redacts the WHOLE `extra` recursively — and
 *     did so under `RedactionConfig.default()`, which has no `regex_patterns`.
 *
 * So a test that exercises `redact()` proves nothing about what is logged.
 * Every case here goes through `mw.before` / `mw.after` and reads the emitted
 * JSON.
 */

import { describe, it, expect } from 'vitest';

import {
  ContextLogger,
  LoggingObserver,
  RedactionConfig,
} from 'apcore-kit/ops';

const SECRET = 'sk-abcdef123456';

function harness(config: RedactionConfig | null) {
  const lines: string[] = [];
  const logger = new ContextLogger({
    name: 'test',
    output: { write: (s: string) => lines.push(s) },
  });
  const obs = new LoggingObserver({ logger, redactionConfig: config ?? undefined });
  const emitted = () => lines.map((l) => JSON.parse(l) as Record<string, unknown>);
  return { obs, emitted };
}

function outcomeSnap(opts: {
  moduleId?: string;
  redactedInputs?: Record<string, unknown> | null;
  redactedOutput?: Record<string, unknown> | null;
}) {
  return {
    attemptId: 'att-1',
    traceId: 'trace-1',
    moduleId: opts.moduleId ?? 'executor.x.y',
    moduleOutcome: 'ok',
    errorCode: null,
    durationMs: 2,
    redactedInputs: opts.redactedInputs ?? {},
    redactedOutput: opts.redactedOutput ?? null,
  };
}

describe('LoggingObserver honours the configured rules for the WHOLE record', () => {
  const payload = () => ({
    top: SECRET,
    items: [SECRET],
    nested: { key: SECRET },
  });

  it('redacts a secret at every position of a logged input', () => {
    const rc = new RedactionConfig({ sensitiveKeys: [], regexPatterns: ['sk-[A-Za-z0-9]{6,}'] });
    const { obs, emitted } = harness(rc);
    obs.observe(outcomeSnap({ redactedInputs: payload() }));

    const inputs = (emitted()[0]?.extra as Record<string, unknown>)?.['inputs'] as Record<
      string,
      unknown
    >;
    expect(inputs['top']).toBe('***REDACTED***');
    expect(inputs['items']).toEqual(['***REDACTED***']);
    expect(inputs['nested']).toEqual({ key: '***REDACTED***' });
  });

  it('redacts a secret at every position of a logged output', () => {
    const rc = new RedactionConfig({ sensitiveKeys: [], regexPatterns: ['sk-[A-Za-z0-9]{6,}'] });
    const { obs, emitted } = harness(rc);
    obs.observe(outcomeSnap({ redactedInputs: {}, redactedOutput: payload() }));

    const out = (emitted()[0]?.extra as Record<string, unknown>)?.['output'] as Record<
      string,
      unknown
    >;
    expect(out['top']).toBe('***REDACTED***');
    expect(out['items']).toEqual(['***REDACTED***']);
    expect(out['nested']).toEqual({ key: '***REDACTED***' });
  });

  it('a NARROWED rule set is not widened again by the logger default', () => {
    const rc = new RedactionConfig({ sensitiveKeys: [], regexPatterns: [] });
    const { obs, emitted } = harness(rc);
    obs.observe(outcomeSnap({ redactedInputs: { password: 'hunter2' } }));

    const inputs = (emitted()[0]?.extra as Record<string, unknown>)?.['inputs'] as Record<
      string,
      unknown
    >;
    expect(inputs['password']).toBe('hunter2');
  });

  it('with NO config supplied the shipped defaults still apply', () => {
    const { obs, emitted } = harness(null);
    const inputs0 = { password: 'hunter2', nested: { token: 'abc' } };
    obs.observe(outcomeSnap({ redactedInputs: inputs0 }));

    const inputs = (emitted()[0]?.extra as Record<string, unknown>)?.['inputs'] as Record<
      string,
      unknown
    >;
    expect(inputs['password']).toBe('***REDACTED***');
    expect(inputs['nested']).toEqual({ token: '***REDACTED***' });
  });

  it('correlation fields survive a rule that would match them', () => {
    const rc = new RedactionConfig({ sensitiveKeys: [], regexPatterns: ['.*'] });
    const { obs, emitted } = harness(rc);
    obs.observe(outcomeSnap({ redactedInputs: {} }));

    const extra = emitted()[0]?.extra as Record<string, unknown>;
    expect(extra['module_id']).toBe('executor.x.y');
  });
});
