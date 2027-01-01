import { APCore } from "apcore-js";
import { runCli } from "apcore-kit/cli/embedded";

const app = new APCore();
await app.register("tools.file.analyze", {
  description: "Measure a local file and optionally count lines",
  inputSchema: {
    type: "object", required: ["path"], additionalProperties: false,
    properties: {
      path: { type: "string", minLength: 1 },
      includeLines: { type: "boolean", default: true },
    },
  },
  outputSchema: {
    type: "object", required: ["bytes"],
    properties: { bytes: { type: "integer" }, lines: { type: "integer" } },
  },
  async execute({ path, includeLines }) {
    const { readFile, stat } = await import("node:fs/promises");
    if (!includeLines) return { bytes: (await stat(path)).size };
    const content = await readFile(path);
    const lines = content.filter(byte => byte === 10).length + Number(content.length > 0 && content.at(-1) !== 10);
    return { bytes: content.length, lines };
  },
});

const result = await runCli({
  progName: "tools", version: "1.0.0", registry: app.registry, executor: app.executor,
  commands: {
    "tools.file.analyze": {
      path: ["file", "analyze"], aliases: ["file:analyze"], positional: ["path"],
      flags: { includeLines: "lines" }, examples: ["tools file analyze README.md --no-lines"],
    },
  },
  exitCodes: { SCHEMA_VALIDATION_ERROR: 2 },
  stdout: process.stdout, stderr: process.stderr,
}, process.argv.slice(2));
process.exitCode = result.exitCode;
