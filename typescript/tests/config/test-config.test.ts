import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { Config } from '../../src/config/config.js';
import { ConfigError, ConfigNotFoundError } from '../../src/config/errors.js';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as os from 'node:os';

describe('Config', () => {
  it('creates with provided data', () => {
    const cfg = new Config({ name: 'test' });
    expect(cfg.get('name')).toBe('test');
  });

  it('creates with no arguments', () => {
    const cfg = new Config();
    expect(cfg.get('anything')).toBeUndefined();
  });

  it('returns various value types', () => {
    const cfg = new Config({
      str: 'hello',
      num: 42,
      bool: true,
      arr: [1, 2, 3],
      obj: { nested: true },
      nil: null,
    });
    expect(cfg.get('str')).toBe('hello');
    expect(cfg.get('num')).toBe(42);
    expect(cfg.get('bool')).toBe(true);
    expect(cfg.get('arr')).toEqual([1, 2, 3]);
    expect(cfg.get('obj')).toEqual({ nested: true });
    expect(cfg.get('nil')).toBeNull();
  });

  it('traverses nested objects with dot-path', () => {
    const cfg = new Config({
      database: {
        host: 'db.example.com',
        port: 5432,
        credentials: { user: 'admin', password: 'secret' },
      },
    });
    expect(cfg.get('database.host')).toBe('db.example.com');
    expect(cfg.get('database.port')).toBe(5432);
    expect(cfg.get('database.credentials.user')).toBe('admin');
  });

  it('returns nested object for partial path', () => {
    const cfg = new Config({ a: { b: { c: 'deep' } } });
    expect(cfg.get('a.b')).toEqual({ c: 'deep' });
  });

  it('returns undefined when key missing and no default', () => {
    const cfg = new Config({ x: 1 });
    expect(cfg.get('y')).toBeUndefined();
  });

  it('returns default value when key missing', () => {
    const cfg = new Config({ x: 1 });
    expect(cfg.get('y', 'fallback')).toBe('fallback');
    expect(cfg.get('y', 42)).toBe(42);
  });

  it('returns default when dot-path partially exists', () => {
    const cfg = new Config({ a: { b: 1 } });
    expect(cfg.get('a.c', 'default')).toBe('default');
    expect(cfg.get('a.b.c.d', 'deep-default')).toBe('deep-default');
  });

  it('returns default when traversal hits non-object', () => {
    const cfg = new Config({ a: 'string-value' });
    expect(cfg.get('a.b', 'default')).toBe('default');
  });

  it('returns default when traversal hits null', () => {
    const cfg = new Config({ a: null });
    expect(cfg.get('a.b', 'default')).toBe('default');
  });

  it('set() updates nested values and rejects unsafe paths', () => {
    const cfg = new Config({});
    cfg.set('a.b.c', 123);
    expect(cfg.get('a.b.c')).toBe(123);
    expect(() => cfg.set('__proto__.x', 1)).toThrow(ConfigError);
    expect(() => cfg.set('', 1)).toThrow(ConfigError);
  });

  it('toJSON() returns a deep clone isolated from internal state', () => {
    const cfg = new Config({ nested: { value: 1 } });
    const snap = cfg.toJSON();
    (snap['nested'] as Record<string, unknown>)['value'] = 999;
    expect(cfg.get('nested.value')).toBe(1);
  });
});

describe('Config.validate', () => {
  it('accepts valid defaults and explicit settings', () => {
    const cfg = new Config({ version: '1.0.0', project: { name: 'demo' } });
    expect(() => cfg.validate()).not.toThrow();
  });

  it('rejects negative timeouts and invalid regex patterns', () => {
    const badTimeout = new Config({ executor: { default_timeout: -1 } });
    expect(() => badTimeout.validate()).toThrow(ConfigError);

    const badDepth = new Config({ executor: { max_call_depth: 0 } });
    expect(() => badDepth.validate()).toThrow(ConfigError);

    const badRegex = new Config({ obs: { redaction: { regex_patterns: ['['] } } });
    expect(() => badRegex.validate()).toThrow(ConfigError);
  });
});

describe('Config.load and reload', () => {
  let tmpDir: string;

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'apcore-cfg-unit-'));
  });

  afterEach(() => {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  it('throws ConfigNotFoundError when explicit file is missing', () => {
    expect(() => Config.load(path.join(tmpDir, 'missing.yaml'))).toThrow(ConfigNotFoundError);
  });

  it('throws ConfigError when YAML root is not a mapping', () => {
    const file = path.join(tmpDir, 'list.yaml');
    fs.writeFileSync(file, '- a\n- b\n', 'utf-8');
    expect(() => Config.load(file)).toThrow(ConfigError);
  });

  it('applies APCORE_* environment overrides with type coercion', () => {
    const cfg = Config.load({
      env: {
        APCORE_EXECUTOR_DEFAULT__TIMEOUT: '45000',
        APCORE_EXTENSIONS_AUTO__DISCOVER: 'false',
        APCORE_PROJECT_NAME: 'from-env',
      },
    });
    expect(cfg.get('executor.default_timeout')).toBe(45000);
    expect(cfg.get('extensions.auto_discover')).toBe(false);
    expect(cfg.get('project.name')).toBe('from-env');
  });

  it('reloads YAML changes from disk and rejects reload when not loaded from file', () => {
    expect(() => new Config({}).reload()).toThrow(ConfigError);

    const file = path.join(tmpDir, 'apcore.yaml');
    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: v1\n', 'utf-8');
    const cfg = Config.load(file);
    expect(cfg.get('project.name')).toBe('v1');

    fs.writeFileSync(file, 'version: "1.0.0"\nproject:\n  name: v2\n', 'utf-8');
    cfg.reload();
    expect(cfg.get('project.name')).toBe('v2');
  });
});

describe('Config.get("") — empty-string key (D-14 / CFG-EMPTY)', () => {
  it('does not throw', () => {
    const cfg = new Config({ a: { b: 1 } });
    expect(() => cfg.get('')).not.toThrow();
    expect(cfg.get('')).toBeUndefined();
  });

  it('takes the ordinary absent-key path, honouring the default', () => {
    const cfg = new Config({ a: { b: 1 } });
    expect(cfg.get('', 'SENTINEL')).toBe('SENTINEL');
  });

  it('control: a present key is unaffected', () => {
    const cfg = new Config({ a: { b: 1 } });
    expect(cfg.get('a.b')).toBe(1);
    expect(cfg.get('a.b', 'SENTINEL')).toBe(1);
  });
});
