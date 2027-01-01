import { setTimeout as delay } from "node:timers/promises";
import { AllowAllAuthorizer, Executor, InMemoryAuditSink, Registry } from "apcore-kit/core";
import { runCli } from "apcore-kit/cli/embedded";

console.log("loading settings");
let calls = 0;
const cancel = new AbortController();
process.on("message", message => { if (message === "cancel") cancel.abort(); });
process.on("SIGINT", () => cancel.abort());
const registry = new Registry();
await registry.register("example.greet", {
  description: "Greet a guest in a fresh process",
  inputSchema: {
    type: "object", required: ["name"], properties: {
      name: { type: "string" },
      mode: { type: "string", enum: ["normal", "wait", "stall", "crash"] },
    },
  },
  outputSchema: { type: "object" },
  async execute({ name, mode }, context) {
    console.log(`worker ${process.pid} started`);
    if (mode === "crash") process.exit(17);
    if (mode === "stall") await delay(60_000); // Deliberately ignore cancellation.
    if (mode === "wait") {
      try { await delay(60_000, undefined, { signal: context.signal }); }
      finally { console.log("cleanup"); }
    }
    return { greeting: `Hello, ${name}`, calls: ++calls };
  },
});
const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
const outcome = await runCli({ registry, executor, stripPrefix: "example", signal: cancel.signal }, process.argv.slice(2));
process.send(outcome);
process.disconnect();
