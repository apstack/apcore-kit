import { Registry, type Context } from "apcore-js";
import { setTimeout } from "node:timers/promises";
import { serve } from "../../../src/mcp/index.js";
import { governedStdioExecutor } from "./stdio-governed-executor.js";
let releaseCleanup!: () => void;
const cleanup = new Promise<void>((resolve) => { releaseCleanup = resolve; });
const releaseFromPeer = (chunk: Buffer) => {
  if (chunk.toString().includes('"test/releaseCleanup"')) releaseCleanup();
};
const registry = new Registry();
const module = {
  description: "Timeout promptly while finalization remains owned", resources: { timeout: 30 },
  inputSchema: { type: "object" }, outputSchema: { type: "object" },
  async execute(_inputs: Record<string, unknown>, context: Context) {
    // The MCP transport must own stdin before this observer starts it flowing.
    process.stdin.on("data", releaseFromPeer);
    try {
      await new Promise<void>((resolve) => {
        if (context.signal.aborted) resolve();
        else context.signal.addEventListener("abort", () => { resolve(); }, { once: true });
      });
    } finally {
      await cleanup;
      console.log("timeout module cleaned");
    }
    return {};
  },
};
await registry.register("wait_for_deadline", module);
try {
  await serve(governedStdioExecutor(registry, "wait_for_deadline"), {
    transport: "stdio", async: false,
    // Early client requests must survive asynchronous server startup.
    onStartup: () => setTimeout(50),
    onShutdown: () => { console.log("timeout shutdown"); },
  });
} finally { process.stdin.off("data", releaseFromPeer); }
