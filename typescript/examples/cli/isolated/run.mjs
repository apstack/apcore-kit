import { runIsolated } from "./host.mjs";

const cancel = new AbortController();
process.once("SIGINT", () => cancel.abort());
process.once("SIGTERM", () => cancel.abort());
const outcome = await runIsolated(process.argv.slice(2), {
  signal: cancel.signal,
  timeoutMs: Number(process.env.EXAMPLE_TIMEOUT_MS ?? 10_000),
});
process.stdout.write(JSON.stringify(outcome) + "\n");
process.exitCode = outcome.exitCode;
