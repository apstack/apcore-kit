import { Type } from "@sinclair/typebox";
import { APCore } from "apcore-js";
import { createCli, GroupedModuleGroup } from "apcore-kit/cli";
import { CommanderError } from "commander";

const core = new APCore();
try {
  const add = core.module({
    id: "math.add",
    description: "Add two numbers.",
    inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
    outputSchema: Type.Object({ sum: Type.Number() }),
    metadata: { display: { cli: {
      summary: "Add two numbers",
      description: "Add two numbers and return their sum. The input flags also accept decimals.",
    } } },
    execute: ({ a, b }) => ({ sum: Number(a) + Number(b) }),
  });
  await add.registration;

  const { registry, executor } = core;
  const math = new GroupedModuleGroup(registry, executor).getCommand("math");
  if (!math) throw new Error("The math command was not registered");
  const cli = createCli({ registry, executor, progName: "example-cli", extraCommands: [math] });
  await cli.parseAsync(process.argv);
} catch (error) {
  if (!(error instanceof CommanderError)) throw error;
  process.exitCode = error.exitCode;
} finally {
  await core.shutdown();
}
