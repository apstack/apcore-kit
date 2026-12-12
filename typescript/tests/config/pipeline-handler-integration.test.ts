import { compileExecutorSettings } from 'apcore-kit/config';
import { fileURLToPath } from 'node:url';
import { describe, it, expect, vi } from 'vitest';

import { testAccessProvider } from './pipeline-access-provider.js';
import { AlwaysDenyHandler, AutoApproveHandler } from 'apcore-js';
import { Config } from 'apcore-kit/config';
import { Executor } from 'apcore-js';
import { Registry } from 'apcore-js';
import { MiddlewareManager } from 'apcore-js';
import { buildStrategyFromConfigAsync } from 'apcore-kit/config';

describe('explicit Kit pipeline assembly', () => {
  it('runs the resolved handler once with the prebuilt executor governance', async () => {
    const registry = new Registry();
    const config = new Config();
    const acl = testAccessProvider('allow');
    const fixture = fileURLToPath(new URL('./fixtures/pipeline-step-handlers.ts', import.meta.url));
    const middlewareManager = new MiddlewareManager();
    const strategy = await buildStrategyFromConfigAsync({
      steps: [{ name: 'configured_handler', handler: `${fixture}:createStep`, before: 'execute' }],
    }, { registry, config, acl: null, approvalHandler: null, middlewareManager });
    const executor = new Executor({
      registry, settings: compileExecutorSettings(config), strategy, acl, approvalHandler: new AlwaysDenyHandler(),
    });
    const execute = vi.fn(() => ({ ok: true }));
    await registry.register('demo.target', {
      description: 'Configured handler target',
      annotations: { requiresApproval: true },
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute,
    });
    await expect(executor.call('demo.target')).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(execute).not.toHaveBeenCalled();

    executor.setApprovalHandler(new AutoApproveHandler());
    const [output, trace] = await executor.callWithTrace('demo.target', {});
    expect(output).toEqual({ ok: true });
    expect(execute).toHaveBeenCalledTimes(1);
    expect(trace.steps.filter((step) => step.name === 'configured_handler' && !step.skipped)).toHaveLength(1);
  });
});
