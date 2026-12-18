/**
 * Cross-language conformance driver for `binding_yaml_canonical.yaml`.
 *
 * The canonical document is written to a real binding file and loaded through
 * Kit's target-loading `BindingLoader`, so the assertions cover
 * parsing, schema-mode selection, annotation/display preservation, and
 * registration — not merely that js-yaml can read the text. `auto_schema` and
 * `schema_ref` are runtime-binding fields, so `apcore-kit/toolkit`'s
 * metadata-only loader rejects them by design.
 */

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import * as yaml from 'js-yaml';
import { Registry } from 'apcore-js';
import { BindingLoader } from 'apcore-kit/toolkit';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'toolkit',
  'fixtures',
  'binding_yaml_canonical.yaml',
);

interface CanonicalEntry {
  module_id: string;
  target: string;
  description: string;
  tags?: string[];
  version?: string;
  auto_schema?: boolean | 'strict';
  annotations?: Record<string, unknown>;
  display?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  input_schema?: Record<string, unknown>;
  output_schema?: Record<string, unknown>;
}

interface CanonicalDocument {
  spec_version: string;
  bindings: CanonicalEntry[];
}

const document = yaml.load(readFileSync(FIXTURE_PATH, 'utf8')) as CanonicalDocument;

describe('Conformance: binding_yaml_canonical.yaml', () => {
  it('parses the declared fields and schema modes', () => {
    expect(document.spec_version).toBe('1.0');
    expect(document.bindings).toHaveLength(3);

    const byId = new Map(document.bindings.map((entry) => [entry.module_id, entry]));
    expect([...byId.keys()]).toEqual([
      'conformance.auto_permissive',
      'conformance.explicit_schema',
      'conformance.auto_strict',
    ]);

    const permissive = byId.get('conformance.auto_permissive')!;
    expect(permissive.target).toBe('conformance_mod:auto_permissive_fn');
    expect(permissive.auto_schema).toBe(true);
    expect(permissive.version).toBe('1.0.0');
    expect(permissive.tags).toEqual(['conformance', 'auto_schema']);
    expect(permissive.annotations).toEqual({
      readonly: true,
      idempotent: true,
      destructive: false,
      requires_approval: true,
      open_world: false,
      cacheable: true,
      cache_ttl: 300,
      cache_key_fields: ['a', 'b'],
      paginated: true,
      pagination_style: 'offset',
      extra: { 'mcp.category': 'email' },
    });

    const explicit = byId.get('conformance.explicit_schema')!;
    expect(explicit.version).toBe('2.0.0');
    expect(explicit.input_schema).toEqual({
      type: 'object',
      properties: { name: { type: 'string' }, count: { type: 'integer' } },
      required: ['name'],
    });
    expect(explicit.output_schema).toEqual({
      type: 'object',
      properties: { greeting: { type: 'string' } },
      required: ['greeting'],
    });
    expect(explicit.display).toEqual({ alias: 'explicit_test', cli: { alias: 'explicit-test' } });

    const strict = byId.get('conformance.auto_strict')!;
    expect(strict.auto_schema).toBe('strict');
    expect(strict.metadata).toEqual({ owner_team: 'conformance' });
  });

  it('loads and registers all three entries from a real binding file', async () => {
    const root = mkdtempSync(join(tmpdir(), 'apcore-canonical-binding-'));
    try {
      const modulePath = join(root, 'conformance_mod.mjs');
      writeFileSync(
        modulePath,
        [
          "export const inputSchema = { type: 'object', properties: {} };",
          "export const outputSchema = { type: 'object', properties: {} };",
          "export function auto_permissive_fn() { return {}; }",
          "export function explicit_fn() { return { greeting: 'hello' }; }",
          "export function strict_fn() { return {}; }",
          '',
        ].join('\n'),
      );

      const rewritten: CanonicalDocument = {
        spec_version: document.spec_version,
        bindings: document.bindings.map((entry) => ({
          ...entry,
          target: `${modulePath}:${entry.target.split(':')[1]}`,
        })),
      };
      const bindingPath = join(root, 'canonical.binding.yaml');
      writeFileSync(bindingPath, yaml.dump(rewritten));

      const registry = new Registry();
      const modules = await new BindingLoader().loadBindings(bindingPath, registry);
      expect(modules).toHaveLength(3);
      expect([...registry.list()].sort()).toEqual([
        'conformance.auto_permissive',
        'conformance.auto_strict',
        'conformance.explicit_schema',
      ]);

      const byId = new Map(modules.map((module) => [module.moduleId, module]));
      const permissive = byId.get('conformance.auto_permissive')!;
      expect(permissive.version).toBe('1.0.0');
      expect(permissive.tags).toEqual(['conformance', 'auto_schema']);
      expect(permissive.annotations?.readonly).toBe(true);
      expect(permissive.annotations?.idempotent).toBe(true);
      expect(permissive.annotations?.requiresApproval).toBe(true);
      expect(permissive.annotations?.cacheTtl).toBe(300);
      expect(permissive.annotations?.cacheKeyFields).toEqual(['a', 'b']);
      expect(permissive.annotations?.paginationStyle).toBe('offset');
      expect(permissive.annotations?.extra).toEqual({ 'mcp.category': 'email' });

      const explicit = byId.get('conformance.explicit_schema')!;
      expect(explicit.version).toBe('2.0.0');
      expect(explicit.display).toEqual({ alias: 'explicit_test', cli: { alias: 'explicit-test' } });

      const strict = byId.get('conformance.auto_strict')!;
      expect(strict.metadata).toEqual({ owner_team: 'conformance' });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
