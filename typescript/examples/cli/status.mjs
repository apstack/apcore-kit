// node status.mjs check 12 --fields count  ->  {"report":{"count":12}}, exit 7
import { APCore } from "apcore-js";
import { runCli } from "apcore-kit/cli/embedded";

const app = new APCore();
await app.register("tools.check", {
  description: "Check whether a count is within the configured limit",
  inputSchema: {
    type: "object", required: ["count"],
    properties: { count: { type: "integer" }, maxCount: { type: "integer", default: 10 } },
  },
  outputSchema: {
    type: "object", required: ["count", "withinLimit"],
    properties: { count: { type: "integer" }, withinLimit: { type: "boolean" } },
  },
  execute: ({ count, maxCount }) => ({ count, withinLimit: count <= maxCount }),
});

const outcome = await runCli({
  registry: app.registry, executor: app.executor, progName: "tools", stripPrefix: "tools",
  commands: { "tools.check": { positional: ["count"] } },
  flagNaming: "kebab-case",
  adaptStatus: ({ result }) => ({ ok: result.withinLimit, exitCode: result.withinLimit ? 0 : 7 }),
  adapt: o => o.moduleId && !o.result.error ? { ...o, result: { report: o.result } } : o,
  stdout: process.stdout, stderr: process.stderr,
}, process.argv.slice(2));
process.exitCode = outcome.exitCode;
