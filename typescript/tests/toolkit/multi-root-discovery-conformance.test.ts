/** Run multi-root configuration through Kit discovery using actual module files. */

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import yaml from 'js-yaml';

import { fileURLToPath } from 'node:url';
import { Config } from 'apcore-kit/config';
import { createDiscoveryRegistry } from 'apcore-kit/toolkit';

interface MultiRootCase {
  readonly id: string;
  readonly input: { readonly extensions: Record<string, unknown> };
  readonly expected: {
    readonly module_ids?: readonly string[];
    readonly raises?: boolean;
    readonly error_message_contains?: string;
  };
}

const fixture: { test_cases: readonly MultiRootCase[] } = JSON.parse(
  fs.readFileSync(
    path.join(
      path.dirname(fileURLToPath(import.meta.url)),
      '..',
      '..',
      '..',
      'conformance',
      'toolkit',
      'fixtures',
      'multi_root_discovery.json',
    ),
    'utf-8',
  ),
);

const MODULE = [
  'export default {',
  "  inputSchema: { type: 'object' },",
  "  outputSchema: { type: 'object' },",
  "  description: 'Discoverable probe module.',",
  '  execute: () => ({ ok: true }),',
  '};',
  '',
].join('\n');

function tree(extensions: Record<string, unknown>): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'apcore-multi-root-'));
  for (const name of ['alpha', 'beta']) {
    const leaf = path.join(root, name, 'executor', 'svc');
    fs.mkdirSync(leaf, { recursive: true });
    fs.writeFileSync(path.join(leaf, 'mod.ts'), MODULE, 'utf-8');
  }
  fs.writeFileSync(
    path.join(root, 'apcore.yaml'),
    yaml.dump({ version: '1.0', project: { name: 'multi-root-probe' }, extensions }),
    'utf-8',
  );
  return root;
}

let cwd: string;
beforeEach(() => {
  cwd = process.cwd();
});
afterEach(() => {
  process.chdir(cwd);
});

describe('multi_root_discovery.json', () => {
  for (const testCase of fixture.test_cases) {
    it(testCase.id, async () => {
      const root = tree(testCase.input.extensions);
      process.chdir(root);
      const config = Config.load(path.join(root, 'apcore.yaml'));
      const elsewhere = fs.mkdtempSync(path.join(root, 'other-'));
      process.chdir(elsewhere);

      if (testCase.expected.raises === true) {
        await expect(createDiscoveryRegistry(undefined, { config })).rejects.toThrow(
          new RegExp(testCase.expected.error_message_contains as string),
        );
        return;
      }
      const registry = await createDiscoveryRegistry(undefined, { config });
      expect([...registry.moduleIds].sort()).toEqual([...testCase.expected.module_ids!]);
    });
  }
});

describe('configured discovery roots', () => {
  it('follows the filesystem through a symlink and parent segment in a root list', async () => {
    const root = tree({ roots: [{ root: 'link/../alpha', namespace: 'resolved' }] });
    try {
      const physical = path.join(root, 'outside', 'alpha');
      const target = path.join(root, 'outside', 'target');
      fs.mkdirSync(physical, { recursive: true });
      fs.mkdirSync(target);
      fs.symlinkSync(target, path.join(root, 'link'), 'dir');
      fs.writeFileSync(path.join(physical, 'physical.mjs'), MODULE, 'utf-8');
      const config = Config.load(path.join(root, 'apcore.yaml'));
      const registry = await createDiscoveryRegistry(undefined, { config });
      expect([...registry.moduleIds]).toEqual(['resolved.physical']);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it('uses the single configured root when an optional root list is empty', async () => {
    const root = tree({ root: 'alpha', roots: [] });
    try {
      const config = Config.load(path.join(root, 'apcore.yaml'));
      const registry = await createDiscoveryRegistry(undefined, { config });
      expect([...registry.moduleIds]).toEqual(['executor.svc.mod']);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});
