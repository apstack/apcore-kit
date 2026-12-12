import { runSandboxRunner } from "./sandbox.js";

const moduleId = process.argv[2];
if (!moduleId) {
  process.stderr.write("Sandbox worker requires a module ID.\n");
  process.exit(1);
}

try {
  await runSandboxRunner(moduleId);
} catch (error) {
  process.stderr.write(`Sandbox worker failed: ${error}\n`);
  process.exit(1);
}
