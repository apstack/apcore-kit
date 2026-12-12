import { fileURLToPath } from 'node:url';
import { describe, it, expect, vi } from 'vitest';
import {
  AllowAllAuthorizer, Context, ExecutionStrategy, Executor, MiddlewareManager,
  NoopAuditSink, PipelineEngine, Registry,
} from 'apcore-js';
import { buildStrategyFromConfigAsync, Config } from 'apcore-kit/config';

describe('explicit Kit pipeline assembly', () => {
  it('runs a dynamically loaded standalone step while keeping it out of governed calls', async () => {
    const registry = new Registry();
    const config = new Config();
    const fixture = fileURLToPath(new URL('./fixtures/pipeline-step-handlers.ts', import.meta.url));
    const strategy = await buildStrategyFromConfigAsync({
      steps: [{ name: 'configured_handler', handler: `${fixture}:createStep`, before: 'execute' }],
    }, { registry, config, acl: null, approvalHandler: null, middlewareManager: new MiddlewareManager() });
    const step = strategy.steps.find(candidate => candidate.name === 'configured_handler');
    expect(step).toBeDefined();
    const standalone = new ExecutionStrategy('custom', [step!]);
    const [, trace] = await new PipelineEngine().run(standalone, {
      moduleId: 'demo.target', inputs: {}, context: Context.create(),
    });
    expect(trace.steps.filter(entry => entry.name === 'configured_handler' && !entry.skipped)).toHaveLength(1);

    const execute = vi.fn(() => ({ ok: true }));
    await registry.register('demo.target', {
      description: 'Approval-gated target',
      annotations: { requiresApproval: true },
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute,
    });
    const providers = { registry, authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink() };
    expect(() => new Executor({ ...providers, strategy } as never)).toThrow(/Governed Assembly/);
    await expect(new Executor(providers).call('demo.target')).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
  });
});
