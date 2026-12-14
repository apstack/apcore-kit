import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as os from 'node:os';
import { Config } from '../../src/config/config.js';

const VALID_YAML = `
version: "1.0.0"
extensions:
  root: ./extensions
  auto_discover: false
schema:
  root: ./schemas
acl:
  root: ./acl
  default_effect: deny
project:
  name: discovery-test
`.trim();

function makeTempDir(): string {
  return fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'apcore-discovery-')));
}

function cleanDir(dir: string): void {
  fs.rmSync(dir, { recursive: true, force: true });
}

describe('Config.discover', () => {
  let tmpDir: string;
  let originalCwd: string;

  beforeEach(() => {
    tmpDir = makeTempDir();
    originalCwd = process.cwd();
    process.chdir(tmpDir);
    vi.stubEnv('APCORE_CONFIG_FILE', '');
  });

  afterEach(() => {
    process.chdir(originalCwd);
    cleanDir(tmpDir);
    vi.unstubAllEnvs();
  });

  it('uses APCORE_CONFIG_FILE env var path when set', () => {
    const configPath = path.join(tmpDir, 'custom.yaml');
    fs.writeFileSync(configPath, VALID_YAML);
    vi.stubEnv('APCORE_CONFIG_FILE', configPath);
    const result = Config.discover();
    expect(result.sourcePath).toBe(configPath);
    expect(result.get('project.name')).toBe('discovery-test');
  });

  it('returns default Config with null sourcePath when no config file is found', () => {
    vi.stubEnv('APCORE_CONFIG_FILE', '');
    vi.stubEnv('HOME', path.join(tmpDir, 'nonexistent_home'));
    const result = Config.discover();
    expect(result.sourcePath).toBeNull();
    expect(result.get('extensions.root')).toBe('./extensions');
  });

  it.each(['project.yaml', 'project.yml', 'apcore.yaml', 'apcore.yml'])(
    'discovers %s when present in cwd',
    (filename) => {
      vi.stubEnv('APCORE_CONFIG_FILE', '');
      fs.writeFileSync(path.join(tmpDir, filename), VALID_YAML);
      const result = Config.discover();
      expect(result.sourcePath).toBe(path.join(tmpDir, filename));
      expect(result.get('project.name')).toBe('discovery-test');
    },
  );

  it('env var takes priority over cwd file', () => {
    const envFile = path.join(tmpDir, 'env.yaml');
    fs.writeFileSync(envFile, VALID_YAML);
    fs.writeFileSync(path.join(tmpDir, 'project.yaml'), VALID_YAML);
    vi.stubEnv('APCORE_CONFIG_FILE', envFile);
    const result = Config.discover();
    expect(result.sourcePath).toBe(envFile);
  });
});

describe('Config.load discovery integration', () => {
  let tmpDir: string;
  let originalCwd: string;

  beforeEach(() => {
    tmpDir = makeTempDir();
    originalCwd = process.cwd();
    process.chdir(tmpDir);
    vi.stubEnv('APCORE_CONFIG_FILE', '');
  });

  afterEach(() => {
    process.chdir(originalCwd);
    cleanDir(tmpDir);
    vi.unstubAllEnvs();
  });

  it('returns defaults when no file is given', () => {
    vi.stubEnv('HOME', path.join(tmpDir, 'nonexistent_home'));
    const config = Config.load();
    expect(config).toBeInstanceOf(Config);
    expect(config.get('extensions.root')).toBe('./extensions');
  });

  it('loads discovered file via Config.discover() and reads project name', () => {
    vi.stubEnv('APCORE_CONFIG_FILE', '');
    const configPath = path.join(tmpDir, 'project.yaml');
    fs.writeFileSync(configPath, VALID_YAML);
    const config = Config.discover();
    expect(config.get('project.name')).toBe('discovery-test');
  });

  it('loads file from APCORE_CONFIG_FILE env var', () => {
    const configPath = path.join(tmpDir, 'custom.yaml');
    fs.writeFileSync(configPath, VALID_YAML);
    vi.stubEnv('APCORE_CONFIG_FILE', configPath);
    const config = Config.load();
    expect(config.get('project.name')).toBe('discovery-test');
  });

  it('explicit path still works', () => {
    const configPath = path.join(tmpDir, 'explicit.yaml');
    fs.writeFileSync(configPath, VALID_YAML);
    const config = Config.load(configPath);
    expect(config.get('project.name')).toBe('discovery-test');
  });
});

describe('APCORE_CONFIG_FILE is not a configuration override', () => {
  const MINIMAL_YAML = 'version: "1.0.0"\nproject:\n  name: demo\n';
  const NAMESPACE_YAML = 'apcore:\n  version: "1.0.0"\n  project:\n    name: demo\n';

  let tmpDir: string;
  let savedApcoreEnv: Record<string, string | undefined>;

  beforeEach(() => {
    tmpDir = makeTempDir();
    savedApcoreEnv = {};
    for (const name of Object.keys(process.env)) {
      if (name.startsWith('APCORE_')) {
        savedApcoreEnv[name] = process.env[name];
        delete process.env[name];
      }
    }
  });

  afterEach(() => {
    for (const name of Object.keys(process.env)) {
      if (name.startsWith('APCORE_')) delete process.env[name];
    }
    for (const [name, value] of Object.entries(savedApcoreEnv)) {
      if (value !== undefined) process.env[name] = value;
    }
    cleanDir(tmpDir);
  });

  it('legacy mode does not inject config.file from APCORE_CONFIG_FILE', () => {
    const configPath = path.join(tmpDir, 'custom.yaml');
    fs.writeFileSync(configPath, MINIMAL_YAML);
    process.env['APCORE_CONFIG_FILE'] = configPath;

    const config = Config.load(configPath);

    expect(config.get('config.file')).toBeUndefined();
    expect(config.get('project.name')).toBe('demo');
    expect(config.get('version')).toBe('1.0.0');
  });

  it('namespace mode does not inject config.file from APCORE_CONFIG_FILE', () => {
    const configPath = path.join(tmpDir, 'ns.yaml');
    fs.writeFileSync(configPath, NAMESPACE_YAML);
    process.env['APCORE_CONFIG_FILE'] = configPath;

    const config = Config.load(configPath);

    expect(config.get('config.file')).toBeUndefined();
    expect(config.get('apcore.config.file')).toBeUndefined();
    expect(config.get('apcore.project.name')).toBe('demo');
    expect(config.get('apcore.version')).toBe('1.0.0');
  });

  it('real overrides still reach the loaded config', () => {
    const configPath = path.join(tmpDir, 'custom.yaml');
    fs.writeFileSync(configPath, MINIMAL_YAML);
    process.env['APCORE_CONFIG_FILE'] = configPath;
    process.env['APCORE_BINDINGS_DIR'] = './generated';

    const config = Config.load(configPath);

    expect(config.get('config.file')).toBeUndefined();
    expect(config.get('bindings.dir')).toBe('./generated');
    expect(config.get('project.name')).toBe('demo');
  });
});
