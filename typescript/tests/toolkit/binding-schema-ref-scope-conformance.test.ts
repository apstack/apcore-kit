/**
 * Cross-language conformance driver for `binding_schema_ref_scope.json`.
 *
 * `schema_ref` resolution lives in the target-loading `BindingLoader`, which
 * Kit surfaces through `apcore-kit/core/full`; `apcore-kit/toolkit`'s loader is
 * metadata-only and deliberately does not read referenced schema files. The
 * driver pins the three authorized roots (declaring directory, conventional
 * sibling `schemas/`, configured `schema.root`) and the three rejection paths.
 */

import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import * as yaml from 'js-yaml';
import { ModuleError } from 'apcore-js';
import { BindingLoader, Config, Registry } from 'apcore-kit/core/full';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'toolkit',
  'fixtures',
  'binding_schema_ref_scope.json',
);

interface SchemaRefCase {
  readonly id: string;
  readonly schema_file?: string;
  readonly schema_ref: string;
  readonly schema_root?: string;
  readonly absolute?: boolean;
  readonly invalid_document?: boolean;
  readonly expected: { registered: boolean; error_code: string | null };
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly SchemaRefCase[];
};

describe('Conformance: binding_schema_ref_scope.json', () => {
  it.each(fixture.test_cases)('$id', async (testCase) => {
    const root = mkdtempSync(join(tmpdir(), 'apcore-binding-schema-ref-'));
    try {
      const bindingDir = join(root, 'bindings');
      mkdirSync(bindingDir);

      const targetPath = join(root, 'target.mjs');
      writeFileSync(targetPath, 'export function echo(inputs) { return inputs; }\n');

      let reference = testCase.schema_ref;
      if (testCase.schema_file !== undefined) {
        const schemaPath = join(root, testCase.schema_file);
        mkdirSync(dirname(schemaPath), { recursive: true });
        if (testCase.invalid_document) {
          // A YAML sequence is a valid document but not a schema mapping; the
          // loader must reject it rather than silently accepting {}.
          writeFileSync(schemaPath, '- not-a-mapping\n');
        } else {
          writeFileSync(
            schemaPath,
            yaml.dump({
              input_schema: { type: 'object' },
              output_schema: { type: 'object' },
            }),
          );
        }
        if (testCase.absolute) reference = schemaPath;
      }

      const moduleId = 'fixture.echo';
      const bindingPath = join(bindingDir, 'fixture.binding.yaml');
      writeFileSync(
        bindingPath,
        yaml.dump({
          spec_version: '1.0',
          bindings: [
            {
              module_id: moduleId,
              target: `${targetPath}:echo`,
              description: 'Echo',
              schema_ref: reference,
            },
          ],
        }),
      );

      let config: Config | undefined;
      if (testCase.schema_root !== undefined) {
        const configPath = join(root, 'apcore.yaml');
        writeFileSync(
          configPath,
          yaml.dump({
            version: '2.0.0',
            project: { name: 'fixture' },
            schema: { root: testCase.schema_root },
          }),
        );
        config = Config.load(configPath);
      }

      const registry = new Registry();
      let actualError: string | null = null;
      try {
        await new BindingLoader().loadBindings(bindingPath, registry, config);
      } catch (error) {
        expect(error).toBeInstanceOf(ModuleError);
        actualError = (error as ModuleError).code;
      }

      expect(actualError).toBe(testCase.expected.error_code);
      expect(registry.list().includes(moduleId)).toBe(testCase.expected.registered);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('drives every case the canonical fixture defines', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'absolute_spelling_of_local_schema',
      'binding_directory',
      'configured_schema_directory',
      'conventional_sibling',
      'invalid_local_schema_document',
      'missing_local_schema',
    ]);
  });
});
