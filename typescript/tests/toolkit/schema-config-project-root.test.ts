import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Config } from 'apcore-kit/config';
import { SchemaLoader } from 'apcore-kit/toolkit';

const MINIMAL_YAML = 'version: "1.0.0"\nproject: {name: probe}\n';
let root: string;
let projectDir: string;
let elsewhereDir: string;
const originalCwd = process.cwd();

function write(path: string, content: string): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
}

beforeEach(() => {
  root = realpathSync(mkdtempSync(join(tmpdir(), 'kit-schema-root-')));
  projectDir = join(root, 'project');
  elsewhereDir = join(root, 'elsewhere');
  mkdirSync(projectDir);
  mkdirSync(elsewhereDir);
});

afterEach(() => {
  process.chdir(originalCwd);
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  rmSync(root, { recursive: true, force: true });
});

describe('SchemaLoader project root', () => {
  it.each([false, true])('keeps numeric path env names in namespace mode %s', (namespace) => {
    const yaml = namespace ? 'apcore:\n  version: "1.0.0"\n  project: {name: probe}\n' : MINIMAL_YAML;
    write(join(projectDir, 'config.yaml'), yaml);
    write(join(projectDir, '123', 'probe.schema.yaml'), 'description: numeric path\ninput_schema: {}\noutput_schema: {}\n');
    vi.stubEnv('APCORE_SCHEMA_ROOT', '123');

    const config = Config.load(join(projectDir, 'config.yaml'));
    expect(config.get('schema.root')).toBe('123');
    expect(new SchemaLoader(config).load('probe').description).toBe('numeric path');
  });

  it.each(['relative', 'absolute'])('uses filesystem traversal for %s paths containing a symlink and parent segment', (kind) => {
    const deep = join(elsewhereDir, 'deep');
    mkdirSync(deep);
    symlinkSync(deep, join(projectDir, 'link'), 'dir');
    for (const [base, marker] of [[projectDir, 'project'], [elsewhereDir, 'physical']]) {
      write(join(base, 'probe', 'probe.schema.yaml'), `description: ${marker}\ninput_schema: {}\noutput_schema: {}\n`);
    }
    process.chdir(projectDir);
    const relative = 'link/../probe';
    const absolute = `${projectDir}/${relative}`;
    const path = kind === 'absolute' ? absolute : relative;
    const config = new Config({ schema: { root: path } });

    expect(config.resolvePathValue(path)).toBe(absolute);
    expect(new SchemaLoader(config).load('probe').description).toBe('physical');
  });

  it('loads SchemaLoader input from the config project outside CWD', () => {
    write(join(elsewhereDir, 'custom.yaml'), `${MINIMAL_YAML}schema:\n  root: "./schemas"\n`);
    write(join(elsewhereDir, 'schemas', 'probe.schema.yaml'), 'description: config root\ninput_schema: {}\noutput_schema: {}\n');
    write(join(projectDir, 'schemas', 'probe.schema.yaml'), 'description: CWD\ninput_schema: {}\noutput_schema: {}\n');
    process.chdir(projectDir);
    vi.spyOn(console, 'warn').mockImplementation(() => {});

    const config = Config.load(join(elsewhereDir, 'custom.yaml'));
    const loader = new SchemaLoader(config);

    expect(config.projectRoot).toBe(elsewhereDir);
    expect(loader.load('probe').description).toBe('config root');
  });

  it('uses the default directories for empty programmatic path values', () => {
    process.chdir(projectDir);
    const config = new Config({ schema: { root: '' } });
    write(join(projectDir, 'probe.schema.yaml'), 'description: project root\ninput_schema: {}\noutput_schema: {}\n');
    write(join(projectDir, 'schemas', 'probe.schema.yaml'), 'description: default directory\ninput_schema: {}\noutput_schema: {}\n');

    expect(new SchemaLoader(config).load('probe').description).toBe('default directory');
  });
});
