import { Registry } from "apcore-js";
import { ContextLogger, LoggingObserver } from "../../../src/ops/index.js";
import { EventEmitter, attachEventEmitter } from "../../../src/runtime/index.js";
import { DisplayResolver } from "../../../src/toolkit/index.js";
import { serve } from "../../../src/mcp/index.js";
import { governedStdioExecutor } from "./stdio-governed-executor.js";

const registry = new Registry();
await registry.register("stdio_noise", {
  description: "Emit ordinary application and dependency diagnostics",
  inputSchema: { type: "object", properties: { fail: { type: "boolean" }, delay: { type: "boolean" } } },
  outputSchema: { type: "object" },
  async execute(inputs: Record<string, unknown>) {
    if (inputs.delay) {
      console.log("delayed tool started");
      await new Promise((resolve) => setTimeout(resolve, 40));
    }
    console.log("application console.log");
    process.stdout.write("application stdout.write\n");
    new DisplayResolver().resolve([], { bindingData: { stdio_noise: {} } });
    if (inputs.fail) throw new Error("fixture tool failure");
    return { ok: true };
  },
});
const executor = governedStdioExecutor(registry, "stdio_noise");
executor.addOutcomeObserver(
  new LoggingObserver(
    new ContextLogger({ output: { write: (line: string) => { console.log(line.trimEnd()); } } }),
  ),
);
const events = new EventEmitter();
events.subscribe({ onEvent: (event) => { console.log("Core observation subscriber", JSON.stringify(event)); } });
const detach = attachEventEmitter(events, { executor });
await serve(executor, {
  transport: "stdio", async: false, dynamic: true,
  onStartup: () => { console.log("startup callback"); },
  onShutdown: async () => {
    detach();
    await events.shutdown();
    console.log("shutdown callback");
  },
});
