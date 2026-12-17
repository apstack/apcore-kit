import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { createDiscoveryRegistry } from 'apcore-kit/toolkit';

const MODULE = `export default {
  description: 'Filesystem module',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
  execute() { return {}; }
};`;

describe('metadata for explicit filesystem discovery', () => {
  let root: string;

  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), 'kit-discovery-metadata-'));
    writeFileSync(join(root, 'probe.mjs'), MODULE);
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  it('uses the metadata sidecar when publishing the module', async () => {
    writeFileSync(join(root, 'probe_meta.yaml'), 'description: Host description\nversion: "2.1.0"\n');
    const registry = await createDiscoveryRegistry([root]);
    expect(registry.getDefinition('probe')).toMatchObject({
      description: 'Host description',
      version: '2.1.0',
    });
  });

  it('does not load a metadata symlink outside its configured discovery root', async () => {
    const other = mkdtempSync(join(tmpdir(), 'kit-discovery-other-root-'));
    try {
      const source = join(other, 'metadata.yaml');
      writeFileSync(source, 'description: Other project\nversion: "3.0.0"\n');
      symlinkSync(source, join(root, 'probe_meta.yaml'), 'file');
      const registry = await createDiscoveryRegistry([root], { followSymlinks: true });
      expect(registry.getDefinition('probe')).toMatchObject({ description: 'Filesystem module' });
    } finally {
      rmSync(other, { recursive: true, force: true });
    }
  });
});

it('rejects reserved ephemeral IDs during filesystem discovery', async () => {
  const fixture = JSON.parse(readFileSync(
    new URL('../../../conformance/toolkit/fixtures/discovery_ephemeral_modules.json', import.meta.url),
    'utf8',
  )) as {
    test_cases: Array<{
      input: { operations: Array<{ file: string }> };
      expected: { error_code: string; events: string[] };
    }>;
  };
  const [testCase] = fixture.test_cases;
  const root = mkdtempSync(join(tmpdir(), 'kit-discovery-ephemeral-'));
  const loads: string[] = [];
  try {
    for (const operation of testCase.input.operations) {
      const file = join(root, `${operation.file}.mjs`);
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, MODULE);
    }
    await expect(createDiscoveryRegistry([root], {
      async moduleLoader(entry) {
        loads.push(entry.moduleId);
        return null;
      },
    })).rejects.toMatchObject({ code: testCase.expected.error_code });
    expect(loads).toEqual(testCase.expected.events);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
