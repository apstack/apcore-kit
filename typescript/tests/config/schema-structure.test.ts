/**
 * Canonical host schema structure assertions moved from Core.
 *
 * Core keeps only `module-schema.schema.json`. Host configuration, ACL,
 * binding, metadata, and system-module schemas are owned here.
 */
import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { findSchemasRoot } from './fixtures.js';

function schema(name: string): any {
  const root = findSchemasRoot();
  return JSON.parse(readFileSync(`${root}/${name}.schema.json`, 'utf8'));
}

describe('host schema structure', () => {
  it('acl-config has the rule-engine fields', () => {
    const s = schema('acl-config');
    expect(s.required).toContain('rules');
    expect(s.properties).toHaveProperty('rules');
    expect(s.properties).toHaveProperty('default_effect');
    expect(s.properties).toHaveProperty('audit');
  });

  it('apcore-config requires only keys without canonical defaults', () => {
    const s = schema('apcore-config');
    expect(s.required).toEqual(['version', 'project']);
    const defaults = Object.keys(schema('defaults').properties);
    for (const key of s.required) expect(defaults).not.toContain(key);
  });

  it('binding has the entry contract', () => {
    const s = schema('binding');
    expect(s.required).toContain('bindings');
    expect(s.$defs.BindingEntry.required).toContain('module_id');
    expect(s.$defs.BindingEntry.required).toContain('target');
  });

  it('module-meta exposes the documented properties', () => {
    const s = schema('module-meta');
    for (const key of ['description', 'dependencies', 'annotations', 'version']) {
      expect(s.properties).toHaveProperty(key);
    }
  });

  it('defaults declares every host namespace', () => {
    const s = schema('defaults');
    for (const key of ['extensions', 'schema', 'acl', 'executor', 'observability']) {
      expect(s.properties).toHaveProperty(key);
    }
  });

  it('system module schemas keep their required output fields', () => {
    const cases: Record<string, string[]> = {
      'sys-control-update-config': ['success', 'key', 'old_value', 'new_value'],
      'sys-control-reload-module': ['success', 'module_id'],
      'sys-control-toggle-feature': ['success', 'module_id', 'enabled'],
      'sys-health-summary': ['project', 'summary', 'modules'],
      'sys-health-module': ['module_id', 'status', 'total_calls', 'error_count', 'error_rate'],
      'sys-manifest-module': ['module_id', 'description'],
      'sys-manifest-full': ['project_name', 'module_count', 'modules'],
    };
    for (const [name, expected] of Object.entries(cases)) {
      const required = schema(name).required as string[];
      for (const key of expected) expect(required).toContain(key);
    }
  });
});
