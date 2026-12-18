import { describe, expect, it } from 'vitest';
import { Context, createIdentity } from 'apcore-js';
import { ACL } from 'apcore-kit/config';

describe('scoped ACL grants', () => {
  it('requires the first matching ACL grant to prove all scopes and uses the root subject separately', async () => {
    const root = createIdentity('alice', 'user', ['reviewer'], {}, { scopes: ['read', 'write'] });
    const leaf = root.delegate(createIdentity('worker', 'agent', ['automation']), ['read']);
    const context = Context.create(leaf);
    const allow = { callers: ['@external'], targets: ['*'], effect: 'allow', description: 'grant' };
    const conditions = {
      scopes: ['read'], identity_types: ['agent'], roles: ['automation'],
      subject_types: ['user'], subject_roles: ['reviewer'], max_delegation_depth: 1,
    };
    const rejecting = [
      new ACL([], 'allow'),
      new ACL([allow, { ...allow, conditions }]),
      new ACL([{ ...allow, conditions: { $or: [{ scopes: ['read'] }] } }]),
      new ACL([{ ...allow, conditions: { ...conditions, scopes: ['read', 'write'] } }], 'allow'),
    ];
    for (const acl of rejecting) {
      expect(acl.check(null, 'fixture.target', context)).toBe(false);
      expect(await acl.asyncCheck(null, 'fixture.target', context)).toBe(false);
      expect(acl.evaluateVisibility(null, 'fixture.target', context).visible).toBe(false);
    }
    const acl = new ACL([{ ...allow, conditions }]);
    expect(acl.check(null, 'fixture.target', context)).toBe(true);
    expect(await acl.asyncCheck(null, 'fixture.target', context)).toBe(true);
    expect(acl.evaluateVisibility(null, 'fixture.target', context).visible).toBe(true);
  });

});
