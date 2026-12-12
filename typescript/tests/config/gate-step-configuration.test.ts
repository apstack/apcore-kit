import { testAccessProvider } from './pipeline-access-provider.js';
/**
 * PROTOCOL_SPEC 5.16.1 "Governance gates cannot be weakened by `configure`"
 * (D-130).
 *
 * The YAML cases live in conformance-gate-step-configure.test.ts. These cover
 * the programmatic paths — every way a step enters an `ExecutionStrategy` —
 * plus the camelCase aliases and the values that stay accepted.
 */

import { describe, expect, it } from 'vitest';


import {
  BuiltinACLCheck,
  BuiltinApprovalGate,
  BuiltinInputValidation,
  buildStandardStrategy,
} from 'apcore-js';
import { MiddlewareManager } from 'apcore-js';
import { ConfigurationError } from 'apcore-js';
import { buildStrategyFromConfigAsync } from 'apcore-kit/config';
import type { Step } from 'apcore-js';
import { Registry } from 'apcore-js';

function deps(): Parameters<typeof buildStandardStrategy>[0] {
  return {
    config: null,
    registry: new Registry(),
    acl: testAccessProvider('deny'),
    approvalHandler: null,
    middlewareManager: new MiddlewareManager(),
  };
}

function thrown(fn: () => unknown): unknown {
  try {
    fn();
  } catch (err) {
    return err;
  }
  return null;
}

async function thrownAsync(fn: () => Promise<unknown>): Promise<unknown> {
  try {
    await fn();
  } catch (err) {
    return err;
  }
  return null;
}

function expectGateRejection(error: unknown, step: string, keys: readonly string[]): void {
  expect(error).toBeInstanceOf(ConfigurationError);
  expect((error as ConfigurationError).code).toBe('PIPELINE_CONFIGURATION_ERROR');
  expect((error as Error).message).toContain(step);
  for (const key of keys) expect((error as Error).message).toContain(`'${key}'`);
}

const weakenedAcl = (): Step =>
  Object.assign(new BuiltinACLCheck(testAccessProvider('deny')), { ignoreErrors: true });

describe('D-130: pipeline.configure on a gate', () => {
  it('names every offending key, in both spellings', async () => {
    const error = await thrownAsync(() =>
      buildStrategyFromConfigAsync(
        { configure: { approval_gate: { ignoreErrors: true, match_modules: ['x.*'], pure: true } } },
        deps(),
      ),
    );
    expectGateRejection(error, 'approval_gate', ['match_modules', 'ignore_errors', 'pure']);
  });

  it('rejects an empty match_modules list on either gate', async () => {
    for (const gate of ['acl_check', 'approval_gate']) {
      const error = await thrownAsync(() =>
        buildStrategyFromConfigAsync({ configure: { [gate]: { match_modules: [] } } }, deps()),
      );
      expectGateRejection(error, gate, ['match_modules']);
    }
  });

  it('accepts pure: false on acl_check', async () => {
    const strategy = await buildStrategyFromConfigAsync(
      { configure: { acl_check: { pure: false } } },
      deps(),
    );
    expect(strategy.steps.find((s) => s.name === 'acl_check')?.pure).toBe(false);
  });

  it('accepts the default values and timeout_ms', async () => {
    const strategy = await buildStrategyFromConfigAsync(
      {
        configure: {
          // `pure: true` is acl_check's own value — validate() must run it.
          acl_check: { pure: true, ignore_errors: false, match_modules: null, timeout_ms: 250 },
          approval_gate: { pure: false, timeoutMs: 1000 },
        } as never,
      },
      deps(),
    );
    expect(strategy.steps.find((s) => s.name === 'acl_check')?.timeoutMs).toBe(250);
    expect(strategy.steps.find((s) => s.name === 'approval_gate')?.timeoutMs).toBe(1000);
  });
});
