import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Registry } from "apcore-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { serve } from "../../src/a2a/serve.js";

describe("A2A startup rejects retired config keys", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it.each([
    ["mcp.pipeline", 'mcp:\n  pipeline: null\n'],
    ["mcp.middleware", 'mcp:\n  middleware: []\n'],
    ["pipeline", 'pipeline: {strategy: custom}\n'],
    ["middleware", 'middleware: []\n'],
  ])("rejects declared %s during standalone startup", async (retiredKey, body) => {
    const dir = mkdtempSync(join(tmpdir(), "kit-a2a-retired-"));
    const file = join(dir, "apcore.yaml");
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    const exit = vi.spyOn(process, "exit").mockImplementation((() => undefined) as never);
    try {
      writeFileSync(file, `apcore: {version: "1.0.0", project: {name: a2a-test}}\n${body}`);
      vi.stubEnv("APCORE_CONFIG_FILE", file);
      const registry = new Registry();
      registry.register("echo", {
        description: "Echo",
        inputSchema: { type: "object" },
        outputSchema: { type: "object" },
        execute: () => ({}),
      }, undefined, {});
      serve(registry);
      await vi.waitFor(() => {
        expect(error).toHaveBeenCalledWith(expect.stringContaining(`Retired configuration key '${retiredKey}'`));
        expect(exit).toHaveBeenCalledWith(1);
      });
    } finally {
      error.mockRestore();
      exit.mockRestore();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
