import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import yaml from 'js-yaml';
import { describe, expect, it, vi } from 'vitest';
import { findFixturesRoot } from './fixtures.js';

type JsonObject = Record<string, unknown>;
interface Case<I> { id: string; input: I; expected: JsonObject }
interface Fixture<I> { test_cases: Case<I>[]; module_contract: JsonObject }

function fixture<I>(name: string): Fixture<I> {
  return JSON.parse(readFileSync(join(findFixturesRoot(), `${name}.json`), 'utf8')) as Fixture<I>;
}

function guardCases<I>(data: Fixture<I>, count: number, keys: string[]): void {
  expect(data.test_cases).toHaveLength(count);
  expect(new Set(data.test_cases.map((testCase) => testCase.id)).size).toBe(count);
  for (const testCase of data.test_cases) {
    for (const key of Object.keys(testCase.expected)) {
      expect(keys, `Unhandled expected field ${testCase.id}.${key}`).toContain(key);
    }
  }
}

function errorCode(error: unknown): string | undefined {
  // Namespace isolation reloads the error constructors too. Read the wire code,
  // not constructor identity, so a different module instance remains observable.
  if (error == null || typeof error !== 'object' || !('code' in error)) return undefined;
  return typeof error.code === 'string' ? error.code : undefined;
}

// D-146, PROTOCOL_SPEC §9.8.2: isolate process-wide registrations via a fresh module.
describe('env_prefix_dispatch.json', () => {
  interface Input { namespaces: { name: string; env_prefix: string }[]; config_file?: JsonObject; env?: Record<string, string> }
  const data = fixture<Input>('env_prefix_dispatch');
  it('handles every canonical case and expected field', () => guardCases(data, 4, ['register_error_code', 'values', 'absent']));
  for (const testCase of data.test_cases) {
    it(testCase.id, async () => {
      const saved = Object.fromEntries(Object.entries(process.env).filter(([key]) => key.startsWith('APCORE')));
      const root = mkdtempSync(join(tmpdir(), 'apcore-env-prefix-'));
      try {
        for (const key of Object.keys(process.env)) if (key.startsWith('APCORE')) delete process.env[key];
        Object.assign(process.env, testCase.input.env ?? {});
        vi.resetModules();
        const { Config: FreshConfig } = await import('../../src/config/legacy-config.js');
        let thrown: unknown;
        try {
          for (const registration of testCase.input.namespaces) {
            FreshConfig.registerNamespace({ name: registration.name, envPrefix: registration.env_prefix });
          }
        } catch (error) { thrown = error; }
        if ('register_error_code' in testCase.expected) {
          expect(errorCode(thrown)).toBe(testCase.expected['register_error_code']);
          return;
        }
        expect(thrown).toBeUndefined();
        const file = join(root, 'apcore.yaml');
        writeFileSync(file, yaml.dump(testCase.input.config_file));
        const config = FreshConfig.load(file);
        for (const [key, value] of Object.entries((testCase.expected['values'] ?? {}) as JsonObject)) expect(config.get(key)).toEqual(value);
        for (const key of (testCase.expected['absent'] ?? []) as string[]) expect(config.get(key) == null).toBe(true);
      } finally {
        for (const key of Object.keys(process.env)) if (key.startsWith('APCORE')) delete process.env[key];
        Object.assign(process.env, saved);
        rmSync(root, { recursive: true, force: true });
      }
    });
  }
});
