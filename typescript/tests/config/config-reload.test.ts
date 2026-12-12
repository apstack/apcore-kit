import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { Config } from 'apcore-kit/config';

describe('configuration reload', () => {
  let root: string;
  const originalCwd = process.cwd();

  beforeEach(() => {
    root = realpathSync(mkdtempSync(join(tmpdir(), 'kit-config-reload-')));
  });

  afterEach(() => {
    process.chdir(originalCwd);
    rmSync(root, { recursive: true, force: true });
  });

  it('keeps the selected file and project root after chdir and symlink replacement', () => {
    const project = join(root, 'project');
    mkdirSync(project);
    const first = join(root, 'first.yaml');
    const second = join(root, 'second.yaml');
    const source = join(project, 'apcore.yaml');
    writeFileSync(first, 'version: "1.0.0"\nschema: {root: ./first}\n');
    writeFileSync(second, 'version: "1.0.0"\nschema: {root: ./second}\n');
    symlinkSync(first, source, 'file');
    process.chdir(project);

    const config = Config.load('apcore.yaml');

    process.chdir(root);
    rmSync(source);
    symlinkSync(second, source, 'file');
    config.reload();

    expect(config.sourcePath).toBe(source);
    expect(config.projectRoot).toBe(project);
    expect(config.resolvePath('schema.root')).toBe(join(project, 'second'));
  });

  it('keeps validated values after a failed reload and accepts a corrected file', () => {
    const source = join(root, 'apcore.yaml');
    const env = { APCORE_SCHEMA_ROOT: './override' };
    writeFileSync(source, 'version: "1.0.0"\nexecutor: {default_timeout: 50}\n');
    const config = Config.load({ filePath: source, env });

    writeFileSync(source, 'version: "12.0.0"\nexecutor: {default_timeout: 99}\n');
    expect(() => config.reload()).toThrow();
    expect(config.get('executor.default_timeout')).toBe(50);

    writeFileSync(source, 'version: "1.0.0"\nexecutor: {default_timeout: 99}\n');
    config.reload();
    expect(config.get('executor.default_timeout')).toBe(99);
    expect(config.resolvePath('schema.root')).toBe(join(root, 'override'));
  });

  it('keeps the last valid snapshot when a reload contains invalid execution settings', () => {
    const source = join(root, 'apcore.yaml');
    writeFileSync(source, 'version: "1.0.0"\nexecutor: {default_timeout: 50}\n');
    const config = Config.load(source);
    writeFileSync(source, 'version: "1.0.0"\nexecutor: {default_timeout: -1}\n');

    expect(() => config.reload()).toThrow(/executor\.default_timeout/);
    expect(config.get('executor.default_timeout')).toBe(50);
  });

  it('rejects invalid document field types and malformed redaction regexes', () => {
    const source = join(root, 'apcore.yaml');
    writeFileSync(source, 'version: 1\nproject: {name: [one]}\n');
    expect(() => Config.load(source)).toThrow(/version.*string[\s\S]*project\.name.*string/);
    writeFileSync(source, 'apcore: {version: "1.0.0", project: {name: probe}}\nobs: {redaction: {regex_patterns: ["["]}}\n');
    expect(() => Config.load(source)).toThrow(/obs\.redaction\.regex_patterns\[0\]/);
  });

  it('validates a yaml_only schema directory relative to the selected configuration', () => {
    const project = join(root, 'project');
    const unrelated = join(root, 'unrelated');
    mkdirSync(project);
    mkdirSync(join(unrelated, 'schemas'), { recursive: true });
    const source = join(project, 'apcore.yaml');
    writeFileSync(source, 'version: "1.0.0"\nschema: {strategy: yaml_only, root: ./schemas}\n');
    process.chdir(unrelated);

    expect(() => Config.load(source)).toThrow(/schema\.root/);
    mkdirSync(join(project, 'schemas'));
    expect(Config.load(source).resolvePath('schema.root')).toBe(join(project, 'schemas'));
  });

  it('reapplies programmatic namespace defaults and preserves the validation opt-out', () => {
    const source = join(root, 'apcore.yaml');
    writeFileSync(source, 'version: "12.0.0"\n');
    const config = Config.load(source, { validate: false });
    config.registerNamespace('host_extensions', { concurrency: 4 });
    writeFileSync(source, 'version: "12.0.0"\nhost_extensions: {enabled: true}\n');

    config.reload();
    expect(config.namespace('host_extensions')).toEqual({ concurrency: 4, enabled: true });
  });

  it('requires a file-backed config', () => {
    expect(() => new Config().reload()).toThrow(/not loaded from a YAML file/);
  });
});
