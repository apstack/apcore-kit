import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { APCore, DenyAllAuthorizer, Executor, InMemoryAuditSink, Registry } from 'apcore-js';
import { asyncServe } from 'apcore-kit/mcp';
import { ACL } from '../../src/config/index.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const authenticator = { authenticate: async () => null };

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

  it.each(['false', '0', '"standard"', '[]', '{remove: [acl_check]}', '{strategy: standard}'])(
    'rejects retired mcp.pipeline configuration with CONFIG_INVALID: %s',
    async (value) => {
      configure(value);
      const executor = new Executor({ registry: new Registry(), governed: true });
      await expect(asyncServe(executor, { authenticator })).rejects.toMatchObject({
        code: 'CONFIG_INVALID',
        message: expect.stringContaining('mcp.pipeline'),
      });
    },
  );

  it.each([false, true])('preserves the prebuilt authorizer with a YAML ACL (APCore client: %s)', async (useClient) => {
    const path = join(directory, 'apcore.yaml');
    writeFileSync(path, 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  acl: {default_effect: allow}\n');
    vi.stubEnv('APCORE_CONFIG_FILE', path);

    const authorizer = new DenyAllAuthorizer();
    const executor = new Executor({ registry: new Registry(), governed: true, authorizer, auditSink: new InMemoryAuditSink() });
    const backend = useClient ? new APCore({ executor }) : executor;
    const app = await asyncServe(backend, { authenticator });
    try {
      expect(executor.governedConfig?.authorizer).toBe(authorizer);
    } finally {
      await app.close();
    }

    await expect(asyncServe(backend, { acl: new ACL(), authenticator })).rejects.toThrow(/authorizer/i);
  });
});
