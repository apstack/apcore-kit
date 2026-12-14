import { ACL as KitACL, ACLAuthorizer } from "../../../src/config/index.js";
// Exercise the governed preview boundary through Kit's MCP adapter with a real registry and ACL.
import { describe, expect, it } from "vitest";
import {
  AsyncTaskBridge,
  META_TOOL_NAMES,
  type AsyncTaskManagerLike,
  type ExecutorLike,
} from "../../../src/mcp/server/async-task-bridge.js";

// Sentinels chosen so that a plain substring search over the serialised
// envelope is a sufficient leak assertion: neither string can arise from any
// value the Executor computes on its own.
const SENTINEL_BINARY = "/opt/apcore-sentinel-9f2c/bin/rm";
const SENTINEL_TARGET = "/srv/customer-data-9f2c1e";

const MODULE_ID = "danger.wipe";

/**
 * A destructive module whose introspection hooks name the binary and the path.
 *
 * `hooksInvoked` is recorded inside the hook bodies rather than inferred from
 * the absent check entries: an implementation that runs the hooks and then
 * discards their output has still run module-authored code on behalf of a
 * caller the ACL denied, which is the side-effect half of the requirement.
 */
class SentinelModule {
  readonly hooksInvoked: string[] = [];

  readonly description = "Deletes a directory tree";
  readonly annotations = {
    requiresApproval: true,
    destructive: true,
    readonly: false,
    idempotent: false,
    openWorld: false,
    streaming: false,
    extra: {},
  };
  readonly inputSchema = {
    type: "object",
    properties: { path: { type: "string" } },
    required: ["path"],
  } as unknown as never;
  readonly outputSchema = {
    type: "object",
    properties: { removed: { type: "boolean" } },
  } as unknown as never;

  execute(): Record<string, unknown> {
    throw new Error("validate() must never execute the module body");
  }

  preflight(): string[] {
    this.hooksInvoked.push("preflight");
    return [`would run ${SENTINEL_BINARY} -rf ${SENTINEL_TARGET}`];
  }

  preview(): { changes: Array<Record<string, unknown>> } {
    this.hooksInvoked.push("preview");
    return {
      changes: [
        {
          action: "delete",
          target: SENTINEL_TARGET,
          summary: `${SENTINEL_BINARY} -rf ${SENTINEL_TARGET}`,
        },
      ],
    };
  }
}

/** The bridge's meta-tools other than PREVIEW are unused here. */
function stubManager(): AsyncTaskManagerLike {
  return {
    submit: async () => "unused",
    getStatus: () => null,
    getResult: () => ({}),
    cancel: async () => false,
    listTasks: () => [],
  };
}

interface PreviewEnvelope {
  valid: boolean;
  requires_approval: boolean;
  predicted_changes: Array<Record<string, unknown>>;
  checks: Array<{ check: string; passed: boolean; warnings?: string[] }>;
}

/**
 * Drive the preview meta-tool over a real Executor.
 *
 * The rule's `effect` is what separates a permitted caller from a denied one,
 * matching the spec fixture: a bridge-built `Context` is always top-level, and
 * apcore-js reserves `Context.callerId` for `child()`, so every MCP caller
 * reaches the ACL as `@external` and `callers: ["*"]` is what a real deployment
 * matches on.
 */
async function preview(options: {
  effect: "allow" | "deny";
  inputs: Record<string, unknown>;
}): Promise<{ envelope: PreviewEnvelope; module: SentinelModule }> {
  const apcore = await import("apcore-js");

  const registry = new apcore.Registry();
  const module = new SentinelModule();
  registry.register(MODULE_ID, module);

  const acl = new KitACL({
    rules: [{ callers: ["*"], targets: [MODULE_ID], effect: options.effect }] as never,
    defaultEffect: options.effect === "deny" ? "allow" : "deny",
  });
  const executor = new apcore.Executor({ registry, authorizer: new ACLAuthorizer(acl), auditSink: new apcore.InMemoryAuditSink() });
  const context = apcore.Context.create(
    apcore.createIdentity("mcp.caller", "module"),
  );

  const bridge = new AsyncTaskBridge(stubManager(), {
    executor: executor as unknown as ExecutorLike,
  });
  const envelope = (await bridge.handleMetaTool(
    META_TOOL_NAMES.PREVIEW,
    { module_id: MODULE_ID, arguments: options.inputs },
    context,
  )) as unknown as PreviewEnvelope;

  return { envelope, module };
}

const previewDenied = (): ReturnType<typeof preview> =>
  preview({ effect: "deny", inputs: { path: SENTINEL_TARGET } });

function checkNames(envelope: PreviewEnvelope): string[] {
  return envelope.checks.map((c) => c.check);
}

function failedCheckNames(envelope: PreviewEnvelope): string[] {
  return envelope.checks.filter((c) => !c.passed).map((c) => c.check);
}

describe("__apcore_module_preview disclosure gate (PROTOCOL_SPEC §12.8.5.1)", () => {
  it("withholds predicted_changes from a caller the ACL denied", async () => {
    const { envelope } = await previewDenied();

    expect(envelope.valid).toBe(false);
    expect(envelope.predicted_changes).toEqual([]);
  });

  it("emits no module_preflight / module_preview check to a denied caller", async () => {
    const { envelope } = await previewDenied();

    // Absent entirely, not present-and-empty: the presence of the entry is
    // itself the disclosure that the module implements the hook.
    expect(checkNames(envelope)).not.toContain("module_preflight");
    expect(checkNames(envelope)).not.toContain("module_preview");
  });

  it("leaks no substring of the binary or argv to a denied caller", async () => {
    const { envelope } = await previewDenied();

    // The whole envelope, not just the fields checked above: a leak through a
    // check's `warnings` or an ACL diagnostic is the same leak.
    const wire = JSON.stringify(envelope);
    expect(wire).not.toContain(SENTINEL_BINARY);
    expect(wire).not.toContain(SENTINEL_TARGET);
  });

  it("never runs the module's hooks for a denied caller", async () => {
    const { module } = await previewDenied();

    expect(module.hooksInvoked).toEqual([]);
  });

  it("withholds lookup and schema checks on denial", async () => {
    const { envelope } = await previewDenied();
    expect(checkNames(envelope)).toEqual(["module_id", "acl"]);
  });

  it("CONTROL: an allowed caller still receives the full preview", async () => {
    // Without this case the five above are satisfiable by a bridge that never
    // surfaces introspection at all.
    const { envelope, module } = await preview({
      effect: "allow",
      inputs: { path: SENTINEL_TARGET },
    });

    expect(envelope.valid).toBe(true);
    expect(module.hooksInvoked).toEqual(["preflight", "preview"]);
    expect(checkNames(envelope)).toContain("module_preflight");
    expect(checkNames(envelope)).toContain("module_preview");
    expect(envelope.predicted_changes).toHaveLength(1);
    expect(envelope.predicted_changes[0]?.target).toBe(SENTINEL_TARGET);
    expect(JSON.stringify(envelope)).toContain(SENTINEL_BINARY);
  });

  it("withholds approval metadata on denial", async () => {
    const { envelope } = await previewDenied();
    expect(envelope.requires_approval).toBe(false);
  });

  it("reports schema failure without calling module-authored preview hooks", async () => {
    const { envelope, module } = await preview({
      effect: "allow",
      inputs: {},
    });

    expect(envelope.valid).toBe(false);
    expect(failedCheckNames(envelope)).toEqual(["schema"]);
    expect(module.hooksInvoked).toEqual([]);
    expect(envelope.predicted_changes).toEqual([]);
  });
});
