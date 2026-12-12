import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  Config,
  _globalNsRegistry,
  _globalEnvMap,
  _envMapClaimed,
  _envPrefixUsed,
  applyEnvOverrides,
  applyNamespaceEnvOverrides,
} from '../../src/config/legacy-config.js';
import { findFixturesRoot, findSchemasRoot } from './fixtures.js';

function loadFixture(name: string): { test_cases: any[]; namespaces: any[] } {
  return JSON.parse(readFileSync(join(findFixturesRoot(), `${name}.json`), 'utf8'));
}

function loadSchema(name: string): unknown {
  return JSON.parse(readFileSync(join(findSchemasRoot(), `${name}.schema.json`), 'utf8'));
}

describe('migrated configuration contracts', () => {
  // --- 8. Config Env Mapping (A12-NS) ---
  const configEnvFixture = loadFixture('config_env');
  // apcore#93: `nested_path_match` was quarantined here as a "pre-existing SDK
  // bug: auto mode with max_depth=2 cannot resolve ROUTER_MAX_TIMEOUT". The
  // quarantine is STALE — `envSuffixToDotPathWithDepth('ROUTER_MAX_TIMEOUT', 2)`
  // returns `router.max_timeout` and `config.get()` reads 30000 back, matching
  // apcore-python's identical algorithm. It is driven with the rest.

  describe('Config Env Mapping (Algorithm A12-NS)', () => {
    beforeEach(() => {
      _globalNsRegistry.clear();
      _globalEnvMap.clear();
      _envMapClaimed.clear();
      _envPrefixUsed.clear();
      // Pins the file selector to a fixed value so a developer's own
      // APCORE_CONFIG_FILE cannot vary what these cases see. Inert since
      // apcore#88: the variable is no longer an override at all, so it can
      // neither reach `data` nor inject the phantom `config.file` it used to.
      vi.stubEnv('APCORE_CONFIG_FILE', '/dev/null');
    });

    configEnvFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const envStyle = tc.env_style || 'auto';
        configEnvFixture.namespaces.forEach((ns: any) => {
          if (ns.name === 'global' && ns.env_map) {
            Config.envMap(ns.env_map);
          } else {
            Config.registerNamespace({
              name: ns.name,
              envPrefix: ns.env_prefix,
              envMap: ns.env_map,
              maxDepth: ns.max_depth || 5,
              envStyle,
            });
          }
        });

        vi.stubEnv(tc.env_var, tc.env_value);

        let data: Record<string, any> = { apcore: {} };
        configEnvFixture.namespaces.forEach((ns: any) => {
          if (ns.name !== 'global') data.apcore[ns.name] = {};
        });

        data = applyNamespaceEnvOverrides(data);
        data = applyEnvOverrides(data);

        const config = new Config(data, envStyle);
        // @ts-ignore
        config._mode = 'namespace';

        if (tc.expected_path === null) {
          expect(config.get(tc.env_var)).toBeUndefined();
        } else {
          const result = config.get(tc.expected_path);
          const actualStr = String(result).toLowerCase();
          const expectedStr = String(tc.expected_value).toLowerCase();
          expect(actualStr).toBe(expectedStr);
        }

        vi.unstubAllEnvs();
      });
    });
  });

  // --- 11. Config Defaults ---
  const configDefaultsFixture = loadFixture('config_defaults');
  describe('Config Defaults Conformance', () => {
    configDefaultsFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const config = Config.fromDefaults();
        const result = config.get(tc.key);
        expect(result).toEqual(tc.expected);
      });
    });
  });

  // --- 13. Defaults Schema Conformance ---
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
        const config = Config.fromDefaults();
        const actual = config.get(dotPath as string);
        expect(actual).toEqual(expected);
      });
    });
  });

});
