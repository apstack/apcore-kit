import { remoteTestEntry } from "../fixtures/remote-entry.js";
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { APCore, DenyAllAuthorizer, Executor, InMemoryAuditSink, Registry } from 'apcore-js';
import { asyncServe, InMemoryApprovalStore } from 'apcore-kit/mcp';
import { TransportManager } from '../../src/mcp/server/transport.js';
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
      await expect(asyncServe(executor, { authenticator, hostConfig: true })).rejects.toMatchObject({
        code: 'CONFIG_INVALID',
        message: expect.stringContaining('mcp.pipeline'),
      });
    },
  );

  it('preserves a bound authorizer with a YAML ACL', async () => {
    const path = join(directory, 'apcore.yaml');
    writeFileSync(path, 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  acl: {default_effect: allow}\n');
    vi.stubEnv('APCORE_CONFIG_FILE', path);

    const bound = remoteTestEntry(new Registry(), { authorizer: new DenyAllAuthorizer() });
    const app = await asyncServe(bound, { authenticator, hostConfig: true });
    await app.close();

    await expect(asyncServe(bound, { acl: new ACL(), authenticator, hostConfig: true })).rejects.toThrow(/authorizer/i);
  });
});

describe('embedded MCP lifecycle', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
  });

  it('leaves unrelated host YAML untouched by default', async () => {
    vi.stubEnv('APCORE_CONFIG_FILE', '/missing-mcp-test-config.yaml');
    const bound = remoteTestEntry(new Registry());
    const app = await asyncServe(bound, { authenticator });
    await app.close();
  });

  it('stops an approval sweep and removes serving observers after startup fails', async () => {
    const bound = remoteTestEntry(new Registry());
    const executor = bound.executor as Executor;
    const observers = executor.executionExtensions.outcomeObservers;
    const store = new InMemoryApprovalStore();
    const start = vi.spyOn(store, 'start');
    const stop = vi.spyOn(store, 'stop');
    const failure = new Error('fixture app startup failed');
    vi.spyOn(TransportManager.prototype, 'buildStreamableHttpApp').mockRejectedValueOnce(failure);
    await expect(asyncServe(bound, { authenticator, observability: true, approvalStore: store }))
      .rejects.toBe(failure);
    expect(start).toHaveBeenCalledOnce();
    expect(stop).toHaveBeenCalledOnce();
    expect(executor.executionExtensions.outcomeObservers).toEqual(observers);
  });

  it('detaches shared executor observers even when closing the transport fails', async () => {
    const bound = remoteTestEntry(new Registry());
    const executor = bound.executor as Executor;
    const observers = executor.executionExtensions.outcomeObservers;
    const failure = new Error('fixture transport close failed');
    const closeTransport = vi.fn().mockRejectedValue(failure);
    vi.spyOn(TransportManager.prototype, 'buildStreamableHttpApp').mockResolvedValueOnce({
      handler: vi.fn(), close: closeTransport,
    });
    const app = await asyncServe(bound, { authenticator, observability: true });
    expect(executor.executionExtensions.outcomeObservers).toHaveLength(observers.length + 2);
    const closing = app.close();
    expect(app.close()).toBe(closing);
    await expect(closing).rejects.toBe(failure);
    expect(closeTransport).toHaveBeenCalledOnce();
    expect(executor.executionExtensions.outcomeObservers).toEqual(observers);
  });
});
