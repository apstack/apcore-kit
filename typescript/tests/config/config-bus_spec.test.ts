/**
 * Spec-traced contract tests for the Kit 0.3 Config Bus.
 */

import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as os from 'node:os';

let tmpDir: string;

beforeEach(() => {
  tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'apcore-bus-spec-'));
  vi.resetModules();
});

afterEach(() => {
  fs.rmSync(tmpDir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

async function loadFresh() {
  const [{ Config }, errors] = await Promise.all([
    import('../../src/config/config.js'),
    import('../../src/config/errors.js'),
  ]);
  return { Config, ...errors };
}

describe('Config Bus Spec Contracts', () => {
  it('config_bus.register_namespace.error.reserved: rejects reserved names', async () => {
    const { Config, ConfigNamespaceReservedError } = await loadFresh();
    expect(() => Config.registerNamespace({ name: 'apcore' })).toThrow(ConfigNamespaceReservedError);
    expect(() => Config.registerNamespace({ name: '_config' })).toThrow(ConfigNamespaceReservedError);
  });

  it('config_bus.register_namespace.error.duplicate_and_prefix_conflict', async () => {
    const { Config, ConfigNamespaceDuplicateError, ConfigEnvPrefixConflictError } = await loadFresh();
    Config.registerNamespace({ name: 'alpha', envPrefix: 'ALPHA' });
    expect(() => Config.registerNamespace({ name: 'alpha', envPrefix: 'OTHER' })).toThrow(
      ConfigNamespaceDuplicateError,
    );
    expect(() => Config.registerNamespace({ name: 'beta', envPrefix: 'ALPHA' })).toThrow(
      ConfigEnvPrefixConflictError,
    );
  });

  it('config_bus.env_map.error.conflict: rejects conflicting global/namespace envMap', async () => {
    const { Config, ConfigEnvMapConflictError } = await loadFresh();
    Config.envMap({ SHARED_VAR: 'a.b' });
    expect(() => Config.envMap({ SHARED_VAR: 'c.d' })).toThrow(ConfigEnvMapConflictError);
    expect(() =>
      Config.registerNamespace({ name: 'ns1', envPrefix: 'NS1', envMap: { SHARED_VAR: 'x' } }),
    ).toThrow(ConfigEnvMapConflictError);
  });

  it('config_bus.load.error.not_found: missing YAML file throws ConfigNotFoundError', async () => {
    const { Config, ConfigNotFoundError } = await loadFresh();
    expect(() => Config.load(path.join(tmpDir, 'nope.yaml'))).toThrow(ConfigNotFoundError);
  });

  it('config_bus.load.strict: rejects unknown framework keys and unknown namespaces', async () => {
    const { Config, ConfigError } = await loadFresh();
    const file = path.join(tmpDir, 'strict.yaml');
    fs.writeFileSync(
      file,
      'apcore:\n  version: "1.0.0"\n  project:\n    name: spec\n  executor:\n    bogus_key: 1\nunknown_ns:\n  a: 1\n_config:\n  strict: true\n',
      'utf-8',
    );
    expect(() => Config.load(file)).toThrow(ConfigError);
  });

  it('config_bus.namespace.returns.clone: mutating returned namespace does not mutate Config', async () => {
    const { Config } = await loadFresh();
    const cfg = new Config({ demo: { count: 1 } });
    const ns = cfg.namespace('demo');
    ns['count'] = 999;
    expect(cfg.get('demo.count')).toBe(1);
  });

  it('config_bus.reload.side_effect: reloads file changes atomically', async () => {
    const { Config } = await loadFresh();
    const file = path.join(tmpDir, 'reload.yaml');
    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: first\n', 'utf-8');
    const cfg = Config.load(file);
    expect(cfg.get('project.name')).toBe('first');
    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: second\n', 'utf-8');
    cfg.reload();
    expect(cfg.get('project.name')).toBe('second');
  });
});
