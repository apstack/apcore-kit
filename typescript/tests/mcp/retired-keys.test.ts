import { remoteTestEntry } from "../fixtures/remote-entry.js";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { InMemoryAuditSink, Executor, Registry, DenyAllAuthorizer } from "apcore-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { asyncServe } from "../../src/mcp/index.js";

const authenticator = { authenticate: async () => null };

function governedExecutor(): Executor {
  return remoteTestEntry(new Registry(), {
    authorizer: new DenyAllAuthorizer(),
    auditSink: new InMemoryAuditSink(),
  });
}

describe("MCP startup rejects declared retired keys", () => {
  let directory: string;

  beforeEach(() => {
    directory = mkdtempSync(join(tmpdir(), "kit-mcp-retired-"));
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    rmSync(directory, { recursive: true, force: true });
  });

  it.each([
    ["mcp.pipeline", 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  pipeline: null\n'],
    ["mcp.middleware", 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmcp:\n  middleware: []\n'],
    ["pipeline", 'apcore: {version: "1.0.0", project: {name: mcp-test}}\npipeline: null\n'],
    ["middleware", 'apcore: {version: "1.0.0", project: {name: mcp-test}}\nmiddleware: []\n'],
    ["mcp.pipeline", 'apcore:\n  version: "1.0.0"\n  project: {name: mcp-test}\n  mcp:\n    pipeline: {strategy: custom}\n'],
    ["mcp.middleware", 'apcore:\n  version: "1.0.0"\n  project: {name: mcp-test}\n  mcp:\n    middleware: [retry]\n'],
  ])("rejects declared %s from file", async (retiredKey, yaml) => {
    const path = join(directory, "apcore.yaml");
    writeFileSync(path, yaml);
    vi.stubEnv("APCORE_CONFIG_FILE", path);
    await expect(asyncServe(governedExecutor(), { hostConfig: true, authenticator })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining(retiredKey),
    });
  });

  it.each([
    ["APCORE_MCP_PIPELINE", "mcp.pipeline"],
    ["APCORE_MCP_MIDDLEWARE", "mcp.middleware"],
    ["APCORE_PIPELINE_STRATEGY", "pipeline"],
    ["APCORE_MIDDLEWARE_ENABLED", "middleware"],
  ])("rejects %s env override as %s", async (envKey, retiredKey) => {
    vi.stubEnv(envKey, "custom");
    await expect(asyncServe(governedExecutor(), { hostConfig: true, authenticator })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining(retiredKey),
    });
  });
});
