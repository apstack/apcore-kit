import { embeddedScope, writeOutput, writeError } from "./embedded-scope.js";
import { ErrorCodes } from "apcore-js";
import type { Executor } from "./cli.js";
import { InvalidCliInputError, ModuleExecutionError, SchemaValidationError, StreamOutputError } from "./errors.js";
import { getAuditLogger } from "./security/audit.js";

interface StepOutcome {
  readonly status: string;
  readonly reason?: string;
  readonly disposition?: string;
}

interface StreamCompletion {
  readonly reason: string;
  readonly output: Record<string, unknown> | null;
  readonly outputValidation: StepOutcome;
  readonly middlewareAfter: StepOutcome;
  readonly errorCode: string | null;
}

export interface StreamExecution {
  readonly chunks: AsyncIterable<unknown>;
  readonly completion: Promise<StreamCompletion>;
  close(): Promise<void>;
}

const coreErrorCodes: ReadonlySet<string> = new Set(Object.values(ErrorCodes));

export function validateStrictStreamOptions(
  executor: Executor,
  sandbox: boolean,
  trace: boolean,
  strategy?: string,
): void {
  if (sandbox || trace || strategy) {
    throw new InvalidCliInputError("--strict-stream cannot be combined with --sandbox, --trace, or --strategy.");
  }
  if (typeof executor.streamWithCompletion !== "function") {
    throw new InvalidCliInputError("Strict streaming requires an Executor with stream completion support.");
  }
}

function stepSucceeded(step: StepOutcome): boolean {
  return step.status === "passed" || (step.status === "skipped" &&
    (step.reason === "not_configured" || step.reason === "no_match" || step.reason === "strategy_skipped"));
}

function completionError(receipt: StreamCompletion): Error | null {
  const after = receipt.middlewareAfter;
  const observersSettled = stepSucceeded(after) || (after.status === "failed" && after.disposition === "ignored");
  if (receipt.reason === "completed" && receipt.output !== null &&
      stepSucceeded(receipt.outputValidation) && observersSettled) return null;
  if (receipt.errorCode !== null && coreErrorCodes.has(receipt.errorCode)) {
    return Object.assign(new Error("Streaming invocation did not complete successfully"), { code: receipt.errorCode });
  }
  if (receipt.reason === "completed" && !stepSucceeded(receipt.outputValidation)) {
    return new SchemaValidationError("Streaming output validation did not complete successfully");
  }
  return new ModuleExecutionError("Streaming invocation did not complete successfully");
}

export async function executeStrictStream(
  executor: Executor,
  moduleId: string,
  input: Record<string, unknown>,
  startTime: number,
  context?: unknown,
): Promise<void> {
  const stream = executor.streamWithCompletion?.(moduleId, input, context);
  if (!stream) {
    throw new InvalidCliInputError("Strict streaming requires an Executor with stream completion support.");
  }
  let writeOrIterationFailed = false;
  let outputFailed = false;
  const stdout = process.stdout;
  const writer = embeddedScope.getStore()?.stdout;
  // A failed write also emits an error event. Keep it from interrupting
  // receipt handling, cleanup, and auditing after the callback rejects.
  const onOutputError = (): void => { outputFailed = true; };
  if (!writer) stdout.on("error", onOutputError);
  try {
    for await (const chunk of stream.chunks) {
      const line = JSON.stringify(chunk) + "\n";
      if (writer) {
        try { await writer.write(line); }
        catch (error) { outputFailed = true; throw error; }
        continue;
      }
      // The failure path can exit the process immediately. Flush each line
      // before advancing so already-emitted JSONL survives a piped exit.
      await new Promise<void>((resolve, reject) => {
        stdout.write(line, error => error ? reject(error) : resolve());
      }).catch((error: unknown) => {
        outputFailed = true;
        throw error;
      });
    }
  } catch {
    writeOrIterationFailed = true;
    // The receipt keeps the canonical failure without exposing the iterator's
    // exception details. Close also stops the invocation if output failed.
    await stream.close();
  } finally {
    if (!writer) stdout.off("error", onOutputError);
  }
  const receipt = await stream.completion;
  if (outputFailed && (receipt.errorCode === null || receipt.errorCode === ErrorCodes.EXECUTION_CANCELLED)) {
    throw new StreamOutputError();
  }
  const failure = completionError(receipt);
  if (failure) throw failure;
  if (writeOrIterationFailed) throw new ModuleExecutionError("Streaming output failed");
  if (!embeddedScope.getStore()) getAuditLogger()?.logExecution(moduleId, input, "success", 0, Math.round(performance.now() - startTime));
}

export async function executeStream(
  executor: Executor,
  moduleId: string,
  input: Record<string, unknown>,
  context: unknown,
  printResult: boolean,
): Promise<void> {
  const stream = executor.stream;
  if (!stream) return;
  const iterator = context === undefined
    ? stream.call(executor, moduleId, input)
    : stream.call(executor, moduleId, input, context);
  let chunks = 0;
  for await (const chunk of iterator) {
    chunks++;
    if (printResult) writeOutput(JSON.stringify(chunk) + "\n");
    if (process.stderr.isTTY) writeError(`\rStreaming ${moduleId}... (${chunks} chunks)`);
  }
  if (process.stderr.isTTY) writeError("\n");
}
