/**
 * Tests for Kit 0.3 Config Bus: namespace registration, reserved namespaces,
 * env prefix dispatch, envMap, namespace(), reload, and strict mode.
 */

import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as os from 'node:os';
import { Config } from '../../src/config/config.js';
import {
  ConfigNamespaceDuplicateError,
  ConfigNamespaceReservedError,
  ConfigEnvPrefixConflictError,
  ConfigEnvMapConflictError,
  ConfigError,
} from '../../src/config/errors.js';

describe('Config.registerNamespace', () => {
  it('registers a new namespace successfully', () => {
    const name = 'test-ns-reg-' + Date.now() + '-' + Math.random().toString(36).slice(2, 6);
    Config.registerNamespace({ name });
    const ns = Config.registeredNamespaces();
    expect(ns.some((n) => n.name === name)).toBe(true);
  });

  it('throws ConfigNamespaceReservedError for "apcore"', () => {
    expect(() => Config.registerNamespace({ name: 'apcore' }))
      .toThrow(ConfigNamespaceReservedError);
  });

  it('throws ConfigNamespaceReservedError for "_config"', () => {
    expect(() => Config.registerNamespace({ name: '_config' }))
      .toThrow(ConfigNamespaceReservedError);
  });

  it('rejects APCORE as custom envPrefix', () => {
    expect(() => Config.registerNamespace({ name: 'custom-apcore-pref', envPrefix: 'APCORE' }))
      .toThrow(ConfigNamespaceReservedError);
  });

  it('throws ConfigNamespaceDuplicateError when re-registered with a different envPrefix', () => {
    const name = 'dup-ns-' + Math.random().toString(36).slice(2, 8);
    Config.registerNamespace({ name, envPrefix: 'DUP_PREFIX_A_' + name.toUpperCase() });
    expect(() =>
      Config.registerNamespace({ name, envPrefix: 'DUP_PREFIX_B_' + name.toUpperCase() }),
    ).toThrow(ConfigNamespaceDuplicateError);
  });

  it('throws ConfigEnvPrefixConflictError when two namespaces claim the same envPrefix', () => {
    const suffix = Math.random().toString(36).slice(2, 8).toUpperCase();
    const prefix = `SHARED_PREF_${suffix}`;
    Config.registerNamespace({ name: `ns-a-${suffix.toLowerCase()}`, envPrefix: prefix });
    expect(() =>
      Config.registerNamespace({ name: `ns-b-${suffix.toLowerCase()}`, envPrefix: prefix }),
    ).toThrow(ConfigEnvPrefixConflictError);
  });

  it('throws ConfigEnvMapConflictError when two namespaces map the same env key', () => {
    const suffix = Math.random().toString(36).slice(2, 8).toUpperCase();
    const envVar = `CONFLICT_ENV_${suffix}`;
    Config.registerNamespace({
      name: `env-a-${suffix.toLowerCase()}`,
      envPrefix: `ENV_A_${suffix}`,
      envMap: { [envVar]: 'host' },
    });
    expect(() =>
      Config.registerNamespace({
        name: `env-b-${suffix.toLowerCase()}`,
        envPrefix: `ENV_B_${suffix}`,
        envMap: { [envVar]: 'host' },
      }),
    ).toThrow(ConfigEnvMapConflictError);
  });
});

describe('Config instance namespaces & reload', () => {
  let tmpDir: string;

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'apcore-bus-'));
  });

  afterEach(() => {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  it('instance.registerNamespace merges defaults and rejects duplicates/reserved', () => {
    const cfg = new Config({ plugin_x: { enabled: true } });
    cfg.registerNamespace('plugin_x', { enabled: false, retries: 3 });
    expect(cfg.namespace('plugin_x')).toEqual({ enabled: true });
    cfg.registerNamespace('plugin_y', { host: 'localhost' });
    expect(cfg.namespace('plugin_y')).toEqual({ host: 'localhost' });
    expect(() => cfg.registerNamespace('plugin_y', {})).toThrow(ConfigNamespaceDuplicateError);
    expect(() => cfg.registerNamespace('apcore', {})).toThrow(ConfigNamespaceReservedError);
    expect(() => cfg.registerNamespace('   ', {})).toThrow(ConfigError);
  });

  it('preserves instance namespace defaults across reload()', () => {
    const file = path.join(tmpDir, 'apcore.yaml');
    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: bus\n', 'utf-8');
    const cfg = Config.load(file);
    cfg.registerNamespace('custom_ns', { timeout: 500 });
    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: bus-v2\ncustom_ns:\n  extra: true\n', 'utf-8');
    cfg.reload();
    expect(cfg.get('project.name')).toBe('bus-v2');
    expect(cfg.namespace('custom_ns')).toEqual({ timeout: 500, extra: true });
  });

  it('dispatches registered namespace env vars with defaults', () => {
    const suffix = Math.random().toString(36).slice(2, 8).toLowerCase();
    const nsName = `cache_${suffix}`;
    const envPrefix = `CACHE_${suffix.toUpperCase()}`;
    Config.registerNamespace({
      name: nsName,
      envPrefix,
      defaults: { ttl: 60, host: '127.0.0.1' },
    });
    const cfg = Config.load({ env: { [`${envPrefix}_TTL`]: '120' } });
    expect(cfg.get(`${nsName}.ttl`)).toBe(120);
    expect(cfg.get(`${nsName}.host`)).toBe('127.0.0.1');
  });
});
