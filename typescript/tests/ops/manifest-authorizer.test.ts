import { describe, expect, it } from 'vitest';
import { Context, Executor, InMemoryAuditSink, Registry } from 'apcore-js';
import { ACL, ACLAuthorizer } from 'apcore-kit/config';
import { registerSysModules } from 'apcore-kit/ops';

describe('governed manifest search', () => {
  it.each([
    [true, false],
    [false, true],
  ])('merges live and declared approval requirements (%s / %s)', async (live, declared) => {
    const registry = new Registry();
    await registry.register('demo.review', {
      description: 'Review',
      annotations: { requiresApproval: live },
      inputSchema: { type: 'object' },
      outputSchema: { type: 'object' },
      execute: () => ({}),
    }, undefined, { annotations: { requires_approval: declared } });
    const authorizer = new ACLAuthorizer(new ACL([
      { callers: ['@external'], targets: ['system.manifest.module', 'demo.review'], effect: 'allow' },
    ]));
    await registerSysModules(registry, { authorizer });
    const executor = new Executor({ registry, governed: true, authorizer, auditSink: new InMemoryAuditSink() });
    const result = await executor.call('system.manifest.module', { module_id: 'demo.review' });
    expect(result).toMatchObject({ annotations: { requires_approval: true } });
    await expect(executor.call('demo.review', {})).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
  });

  it('applies the originating caller policy to the catalog results', async () => {
    const registry = new Registry();
    for (const id of ['demo.echo', 'demo.review']) {
      await registry.register(id, {
        description: id,
        inputSchema: { type: 'object' },
        outputSchema: { type: 'object' },
        execute: () => ({}),
      });
    }
    const authorizer = new ACLAuthorizer(new ACL([
      { callers: ['@external'], targets: ['system.manifest.search', 'demo.echo'], effect: 'allow' },
    ]));
    await registerSysModules(registry, { authorizer });
    const executor = new Executor({ registry, governed: true, authorizer, auditSink: new InMemoryAuditSink() });
    const result = await executor.call('system.manifest.search', { prefix: 'demo.' }, Context.create());
    expect(result).toMatchObject({ items: [{ module_id: 'demo.echo', access_hint: 'allowed' }], next_cursor: null });
    await expect(executor.call('system.manifest.search', { cursor: null }, Context.create())).rejects.toMatchObject({
      code: 'SCHEMA_VALIDATION_ERROR',
    });
  });
});
