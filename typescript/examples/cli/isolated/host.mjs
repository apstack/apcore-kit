import { fork } from "node:child_process";

const failure = (code, exitCode) => ({ ok: false, exitCode, result: { error: true, code } });

export function runIsolated(args, { timeoutMs = 10_000, signal } = {}) {
  const cancelled = failure("WORKER_CANCELLED", 130);
  const failed = failure("WORKER_EXIT", 1);
  if (signal?.aborted) return Promise.resolve(cancelled);
  if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 2_147_483_647) {
    return Promise.resolve(failure("INVALID_TIMEOUT", 2));
  }

  return new Promise(resolve => {
    // Keep the worker path fixed. Both output descriptors go to the host's stderr.
    const child = fork(new URL("./worker.mjs", import.meta.url), args, {
      stdio: ["ignore", 2, 2, "ipc"],
    });
    let result, stopped, grace;
    function stop(reason) {
      if (stopped) return;
      stopped = reason;
      if (child.connected) child.send("cancel", () => {});
      grace = setTimeout(() => child.kill("SIGKILL"), 300);
    }
    const abort = () => stop(cancelled);
    signal?.addEventListener("abort", abort, { once: true });
    const deadline = setTimeout(() => stop(failure("WORKER_TIMEOUT", 124)), timeoutMs);
    child.on("message", message => {
      if (result || typeof message?.ok !== "boolean" || !Number.isInteger(message.exitCode)) stop(failed);
      else result = message;
    });
    child.on("error", () => stop(failed));
    child.once("close", code => {
      clearTimeout(deadline);
      clearTimeout(grace);
      signal?.removeEventListener("abort", abort);
      resolve(stopped ?? (code === 0 && result ? result : failed));
    });
  });
}
