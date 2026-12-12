import { mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createApprovalResult, Executor, InMemoryAuditSink, Registry } from "apcore-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ACL, ACLAuthorizer } from "../../src/config/index.js";
import { createCli } from "../../src/cli/main.js";
import { AuditLogger, getAuditLogger, setAuditLogger } from "../../src/cli/security/audit.js";

const paths: string[] = [];
const originalLogger = getAuditLogger();
const defaultAuditPath = Object.getOwnPropertyDescriptor(AuditLogger, "DEFAULT_PATH")!;
const tty = Object.getOwnPropertyDescriptor(process.stdin, "isTTY");

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  setAuditLogger(originalLogger);
  Object.defineProperty(AuditLogger, "DEFAULT_PATH", defaultAuditPath);
  if (tty) Object.defineProperty(process.stdin, "isTTY", tty);
  else Reflect.deleteProperty(process.stdin, "isTTY");
  for (const path of paths.splice(0)) rmSync(path, { recursive: true, force: true });
});

async function setup() {
  const temp = mkdtempSync(join(tmpdir(), "apcore-cli-audit-"));
  paths.push(temp);
  Object.defineProperty(AuditLogger, "DEFAULT_PATH", { value: join(temp, "audit.jsonl") });
  vi.stubEnv("APCORE_CLI_AUTO_APPROVE", "");
  Object.defineProperty(process.stdin, "isTTY", { value: false, configurable: true });
  const registry = new Registry();
  const execute = vi.fn(async (input: Record<string, unknown>) => ({ target: input.target }));
  await registry.register("jobs.run", {
    description: "Run a job",
    inputSchema: { type: "object", properties: { target: { type: "string" }, blocked: { type: "boolean" } } },
    outputSchema: { type: "object", properties: { target: { type: "string" } } },
    execute,
  });
  const acl = new ACL([
    { callers: ["*"], targets: ["jobs.run"], effect: "deny", conditions: { arguments: { has_key: ["blocked"] } } },
    { callers: ["*"], targets: ["jobs.run"], effect: "allow", approval: "required",
      conditions: { arguments: { has_key: ["target"] } } },
  ], "deny");
  const exit = vi.fn();
  const errors = vi.fn();
  const results = vi.fn();
  const run = async (input: Record<string, unknown>, yes = false, executor?: Executor) => {
    const host = executor ? { registry, executor } : { registry, acl };
    const program = createCli({ ...host, printResult: false, exit, onError: errors, onResult: results,
      errorStream: { write: () => {} } });
    await program.parseAsync(["apcli", "exec", "jobs.run", "--input", JSON.stringify(input), ...(yes ? ["--yes"] : [])],
      { from: "user" });
  };
  return { registry, acl, execute, errors, results, exit, run, auditPath: join(temp, "audit.governed.jsonl") };
}

describe("registry-only CLI", () => {
  it("requires approval on the selected argument scope and records the committed call", async () => {
    const { execute, errors, results, exit, run, auditPath } = await setup();
    await run({ target: "approved" }, true);
    await run({ target: "review" });
    await run({ target: "blocked", blocked: true }, true);
    expect(execute).toHaveBeenCalledTimes(1);
    expect(results).toHaveBeenCalledWith({ target: "approved" }, "jobs.run");
    expect(errors.mock.calls.map(([error]) => error.code)).toEqual(["APPROVAL_DENIED", "ACL_DENIED"]);
    expect(exit.mock.calls.map(([code]) => code)).toEqual([46, 77]);
    const records = readFileSync(auditPath, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    const outcome = records.find((record) => record.outcome === "ok");
    expect(outcome?.executionState).toBe("executed");
    expect(records.filter((record) => record.attemptId === outcome.attemptId)
      .map((record) => record.phase)).toEqual(["intent", "outcome"]);
  });

  it("fails closed when the audit intent cannot be acknowledged", async () => {
    const { auditPath, execute, errors, run } = await setup();
    mkdirSync(auditPath);
    await run({ target: "approved" }, true);
    expect(errors.mock.calls[0]?.[0].code).toBe("AUDIT_RESERVATION_FAILED");
    expect(execute).not.toHaveBeenCalled();
  });

  it("uses the injected governed executor's approval and audit providers", async () => {
    const { registry, acl, execute, errors, run } = await setup();
    const requestApproval = vi.fn(async () => createApprovalResult({ status: "approved" }));
    const audit = new InMemoryAuditSink();
    const executor = new Executor({
      registry,
      governed: true,
      authorizer: new ACLAuthorizer(acl),
      auditSink: audit,
      governedApprovalHandler: {
        requestApproval,
        async verifyApproval() { return { valid: false, status: "rejected" }; },
        async consumeApproval() { return { consumed: false, status: "rejected" }; },
      },
    });
    await run({ target: "approved" }, false, executor);
    expect(errors).not.toHaveBeenCalled();
    expect(requestApproval).toHaveBeenCalledTimes(1);
    expect(execute).toHaveBeenCalledTimes(1);
    expect(audit.records.map((record) => record.phase)).toEqual(["intent", "outcome"]);
  });
});
