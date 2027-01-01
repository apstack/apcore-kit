import { runIsolated } from "./host.mjs";

const cancel = new AbortController();
process.once("SIGINT", () => cancel.abort());
process.once("SIGTERM", () => cancel.abort());
// A supervising Node process can request cooperative cancellation on Windows,
// where sending SIGINT with child.kill() terminates the launcher immediately.
function onMessage(message) {
  if (message === "cancel") cancel.abort();
}
if (process.connected) process.on("message", onMessage);
const outcome = await runIsolated(process.argv.slice(2), {
  signal: cancel.signal,
  timeoutMs: Number(process.env.EXAMPLE_TIMEOUT_MS ?? 10_000),
});
process.off("message", onMessage);
process.stdout.write(JSON.stringify(outcome) + "\n");
process.exitCode = outcome.exitCode;
