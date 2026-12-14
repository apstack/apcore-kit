import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { Config } from '../../src/config/config.js';
import { findFixturesRoot, findSchemasRoot } from './fixtures.js';

function loadFixture(name: string): { test_cases: any[]; namespaces?: any[] } {
  return JSON.parse(readFileSync(join(findFixturesRoot(), `${name}.json`), 'utf8'));
}

function loadSchema(name: string): unknown {
  return JSON.parse(readFileSync(join(findSchemasRoot(), `${name}.schema.json`), 'utf8'));
}

describe('migrated configuration contracts', () => {
  // --- Config Env Mapping (A12-NS) ---
  const configEnvFixture = loadFixture('config_env');

  describe('Config Env Mapping (Algorithm A12-NS)', () => {
    configEnvFixture.test_cases.forEach((tc: any) => {
      it(tc.id, async () => {
        vi.resetModules();
        const { Config: FreshConfig } = await import('../../src/config/config.js');
        const envStyle = tc.env_style || 'auto';
        const builtinPrefixes = new Set(FreshConfig.registeredNamespaces().map((n) => n.envPrefix));
        for (const ns of configEnvFixture.namespaces ?? []) {
          if (ns.name === 'global' && ns.env_map) {
            FreshConfig.envMap(ns.env_map);
          } else if (builtinPrefixes.has(ns.env_prefix)) {
            continue;
          } else {
            FreshConfig.registerNamespace({
              name: ns.name,
              envPrefix: ns.env_prefix,
              envMap: ns.env_map,
              maxDepth: ns.max_depth || 5,
              envStyle,
            });
          }
        }

        const config = FreshConfig.load({ env: { [tc.env_var]: String(tc.env_value) } }, { validate: false });

        if (tc.expected_path === null) {
          expect(config.get(tc.env_var)).toBeUndefined();
        } else {
          let expectedPath = String(tc.expected_path);
          if (expectedPath.startsWith('apcore.')) expectedPath = expectedPath.slice('apcore.'.length);
          if (expectedPath.startsWith('sys.')) expectedPath = `sys_modules.${expectedPath.slice('sys.'.length)}`;
          const result = config.get(expectedPath);
          expect(String(result).toLowerCase()).toBe(String(tc.expected_value).toLowerCase());
        }
      });
    });
  });

  // --- Config Defaults ---
  const configDefaultsFixture = loadFixture('config_defaults');
  describe('Config Defaults Conformance', () => {
    configDefaultsFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const config = new Config();
        const result = config.get(tc.key);
        expect(result).toEqual(tc.expected);
      });
    });
  });

  // --- Defaults Schema Conformance ---
  describe('Defaults Schema Conformance', () => {
    const schema = loadSchema('defaults');

    function extractDefaults(
      props: Record<string, any>,
      prefix = '',
    ): Array<[string, unknown]> {
      const results: Array<[string, unknown]> = [];
      for (const [key, prop] of Object.entries(props)) {
        const dotPath = prefix ? `${prefix}.${key}` : key;
        if ('default' in prop) {
          results.push([dotPath, prop.default]);
        }
        if (prop.type === 'object' && prop.properties) {
          results.push(...extractDefaults(prop.properties, dotPath));
        }
      }
      return results;
    }

    const defaults = extractDefaults((schema as any).properties ?? {});

    defaults.forEach(([dotPath, expected]) => {
      it(`default: ${dotPath}`, () => {
        const config = new Config();
        const actual = config.get(dotPath as string);
        expect(actual).toEqual(expected);
      });
    });
  });
});
