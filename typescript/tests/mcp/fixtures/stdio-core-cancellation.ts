import { Registry, type Context } from "apcore-js";
import { serve } from "../../../src/mcp/index.js";
import { governedStdioExecutor } from "./stdio-governed-executor.js";

const registry = new Registry();
await registry.register("wait_for_abort", {
  description: "Wait cooperatively for real core context cancellation",
  inputSchema: { type: "object" }, outputSchema: { type: "object" },
  async execute(_inputs: Record<string, unknown>, context: Context) {
    console.log("cooperative handler started");
    try {
      await new Promise<void>((resolve) => {
        if (context.signal.aborted) resolve();
        else context.signal.addEventListener("abort", () => { resolve(); }, { once: true });
      });
    } finally {
      await new Promise((resolve) => setTimeout(resolve, 40));
      console.log("cooperative handler aborted");
    }
    return {};
  },
});
await serve(governedStdioExecutor(registry, "wait_for_abort"), {
  transport: "stdio", async: false,
  onShutdown: () => { console.log("transport cancellation finished"); },
});
