import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { APCore, DenyAllAuthorizer, Executor, Registry } from 'apcore-js';
import { asyncServe } from 'apcore-kit/mcp';
import { ACL } from '../../src/config/index.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

describe('MCP startup pipeline validation with a prebuilt Executor', () => {
  let directory: string;

  beforeEach(() => {
    directory = mkdtempSync(join(tmpdir(), 'kit-mcp-pipeline-'));
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    vi.restoreAllMocks();
    rmSync(directory, { recursive: true, force: true });
  });

  function configure(pipeline: string): void {
    const path = join(directory, 'apcore.yaml');
    writeFileSync(path, `apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  pipeline: ${pipeline}\n`);
    vi.stubEnv('APCORE_CONFIG_FILE', path);
  }

  it.each(['false', '0', '"standard"', '[]'])('rejects a pipeline with the wrong shape: %s', async (value) => {
    configure(value);
    const executor = new Executor({ registry: new Registry(), governed: true });
    await expect(asyncServe(executor)).rejects.toMatchObject({
      code: 'PIPELINE_CONFIGURATION_ERROR',
    });
  });

  it('rejects edits to mandatory PEP steps before serving', async () => {
    configure('{remove: [acl_check]}');
    const executor = new Executor({ registry: new Registry(), governed: true });
    await expect(asyncServe(executor)).rejects.toMatchObject({
      code: 'PIPELINE_CONFIGURATION_ERROR',
      message: expect.stringContaining('acl_check'),
    });
  });

  it('keeps the supplied strategy and emits a structured precedence warning', async () => {
    configure('{strategy: standard}');
    const executor = new Executor({ registry: new Registry(), governed: true });
    const strategy = executor.currentStrategy;
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const app = await asyncServe(executor);
    try {
      expect(executor.currentStrategy).toBe(strategy);
      expect(warn).toHaveBeenCalledWith(
        expect.stringContaining('mcp.pipeline'),
        { code: 'MCP_PIPELINE_PREBUILT_EXECUTOR', configPath: 'mcp.pipeline' },
      );
    } finally {
      await app.close();
    }
  });

  it.each([false, true])('preserves the prebuilt authorizer with a YAML ACL (APCore client: %s)', async (useClient) => {
    const path = join(directory, 'apcore.yaml');
    writeFileSync(path, 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  acl: {default_effect: allow}\n');
    vi.stubEnv('APCORE_CONFIG_FILE', path);

    const authorizer = new DenyAllAuthorizer();
    const executor = new Executor({ registry: new Registry(), governed: true, authorizer });
    const backend = useClient ? new APCore({ executor }) : executor;
    const setAcl = vi.spyOn(executor, 'setAcl');
    const app = await asyncServe(backend);
    try {
      expect(executor.governedConfig?.authorizer).toBe(authorizer);
      expect(setAcl).not.toHaveBeenCalled();
    } finally {
      await app.close();
    }

    await expect(asyncServe(backend, { acl: new ACL() })).rejects.toThrow(/authorizer/i);
    expect(setAcl).not.toHaveBeenCalled();
  });
});
