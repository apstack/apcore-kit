import { APCore } from "apcore-js";
import { runCli } from "apcore-kit/cli/embedded";

const app = new APCore();
await app.register("example.greet", {
  description: "Greet a guest",
  inputSchema: {
    type: "object", required: ["name"], additionalProperties: false,
    properties: { name: { type: "string", minLength: 1 } },
  },
  outputSchema: {
    type: "object", required: ["message"],
    properties: { message: { type: "string" } },
  },
  execute: ({ name }) => ({ message: "Hello " + name }),
});

const result = await runCli({
  progName: "example", version: "1.0.0", stripPrefix: "example",
  registry: app.registry, executor: app.executor, stdout: process.stdout,
}, process.argv.slice(2));
process.exitCode = result.exitCode;
