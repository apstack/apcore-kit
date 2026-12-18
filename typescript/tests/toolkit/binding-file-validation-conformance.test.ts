/**
 * Cross-language conformance driver for `binding_file_validation.json`
 * (PROTOCOL_SPEC §5.12.2/§5.12.5, decision D-139).
 *
 * Fixture cases are written as real YAML binding files and loaded through the
 * Kit's target-loading `BindingLoader`, exactly as an application would.
 */

import {
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import * as yaml from 'js-yaml';
import { ModuleError, Registry } from 'apcore-js';
import { BindingLoader } from 'apcore-kit/toolkit';
import { Config } from 'apcore-kit/config';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'toolkit',
  'fixtures',
  'binding_file_validation.json',
);

interface ValidationCase {
  readonly id: string;
  readonly description?: string;
  readonly input: { file: Record<string, any> };
  readonly expected: { error_code?: string; module_ids?: readonly string[] };
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly ValidationCase[];
};

let root: string;
let typedTarget: string;
let untypedTarget: string;

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), 'apcore-binding-file-validation-'));
  typedTarget = join(root, 'typed_target.mjs');
  untypedTarget = join(root, 'untyped_target.mjs');
  writeFileSync(
    typedTarget,
    [
      "export const inputSchema = { type: 'object', properties: { name: { type: 'string' } }, required: ['name'] };",
      "export const outputSchema = { type: 'object', properties: { greeting: { type: 'string' } } };",
      "export function typed_greet() { return { greeting: 'hello' }; }",
      '',
    ].join('\n'),
  );
  writeFileSync(
    untypedTarget,
    "export function untyped_greet() { return { greeting: 'hello' }; }\n",
  );
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

function rewriteTargets(document: Record<string, any>): Record<string, any> {
  const clone = structuredClone(document);
  for (const entry of clone['bindings'] as Array<Record<string, unknown>>) {
    const target = String(entry['target']);
    if (target === 'fixture_targets:typed_greet') {
      entry['target'] = `${typedTarget}:typed_greet`;
    } else if (target === 'fixture_targets:untyped_greet') {
      entry['target'] = `${untypedTarget}:untyped_greet`;
    }
  }
  return clone;
}

describe('Conformance: binding_file_validation.json', () => {
  it.each(fixture.test_cases)('$id', async (testCase) => {
    const document = rewriteTargets(testCase.input.file);
    const bindingPath = join(root, `${testCase.id}.binding.yaml`);
    writeFileSync(bindingPath, yaml.dump(document));

    const registry = new Registry();
    let thrown: unknown = null;
    try {
      await new BindingLoader().loadBindings(bindingPath, registry);
    } catch (error) {
      thrown = error;
    }

    if (testCase.expected.error_code !== undefined) {
      expect(thrown).toBeInstanceOf(ModuleError);
      expect((thrown as ModuleError).code).toBe(testCase.expected.error_code);
      expect(registry.list()).toEqual([]);
    } else {
      expect(thrown).toBeNull();
      expect([...registry.list()].sort()).toEqual([...(testCase.expected.module_ids ?? [])].sort());
    }
  });

  it('drives every case the canonical fixture defines', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'a_complete_explicit_entry_loads',
      'explicit_auto_schema_without_an_inferable_schema_fails',
      'implicit_mode_with_an_inferable_schema_loads',
      'implicit_mode_without_an_inferable_schema_fails',
      'invalid_auto_schema_value_is_rejected',
      'misspelled_schema_key_is_rejected',
      'one_sided_schema_pair_is_rejected',
      'unknown_entry_key_is_rejected',
      'unknown_top_level_key_is_rejected',
    ]);
  });

  it('applies the configured declaration limits before publishing or importing a target', async () => {
    const filePath = join(root, 'limits.binding.yaml');
    writeFileSync(filePath, yaml.dump({
      spec_version: '1.0',
      bindings: [{
        module_id: 'fixture.limit',
        description: '🚀x',
        target: `${root}/absent.mjs:greet`,
        input_schema: { type: 'object' },
        output_schema: { type: 'object' },
      }],
    }));
    const config = new Config({ validation: { binding: { description_max_length: 1 } } });
    const registry = new Registry();
    await expect(new BindingLoader().loadBindings(filePath, registry, config)).rejects.toMatchObject({
      code: 'BINDING_FILE_INVALID',
      message: expect.stringContaining('2 characters'),
    });
    expect(registry.list()).toEqual([]);
  });
});
