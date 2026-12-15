import { remoteTestEntry } from "../../fixtures/remote-entry.js";
import { AllowAllAuthorizer, Executor, Identity, InMemoryAuditSink, Registry, STREAMING_MARKER, compileBoundEntry, createAnnotations, type Authorizer } from "apcore-js";
import { ACL, ACLAuthorizer } from "apcore-kit/config";
import { Type } from "@sinclair/typebox";
import request from "supertest";
import { describe, expect, it, vi } from "vitest";
import { ArtifactLinkPolicy, asyncServe, type HostedArtifact } from "../../../src/a2a/index.js";
import { captureArtifactDeclaration } from "../../../src/a2a/artifact-links.js";
import type { AsyncServeOptions } from "../../../src/a2a/serve.js";

const skill = "test.download";
const host = "downloads.example.test";
const url = `https://${host}/file?token=example`;
const artifact = (): HostedArtifact => ({
  url, filename: "report.txt", mediaType: "text/plain", sizeBytes: 4, expiresAt: Date.now() / 1000 + 30,
});
const auth = {
  authenticate: (headers: Record<string, string>) => headers.authorization === "Bearer alice"
    ? new Identity("alice", "user", [], { claims: { authorized: true } }) : null,
  securitySchemes: () => ({ bearer: { type: "http", scheme: "bearer" } }),
};
const output = { primary: "initial", duplicate: "initial", sensitive: "private" };
const outputSchema = () => Type.Object({
  primary: Type.String({ minLength: 4, "x-a2a-artifact": true }),
  duplicate: Type.String({ "x-a2a-artifact": true }),
  sensitive: Type.String({ "x-a2a-artifact": true, "x-sensitive": true }),
});

function downloadModule() {
  return {
    description: "Download a report",
    inputSchema: Type.Object({}),
    outputSchema: outputSchema(),
    execute: () => ({ ...output }),
  };
}

const entries = new WeakMap<Executor, ReturnType<typeof remoteTestEntry>>();

function createExecutor(
  registry: Registry,
  authorizer: Authorizer = new ACLAuthorizer(
    new ACL({ rules: [{ callers: ["*"], targets: ["*"], effect: "allow" }], defaultEffect: "deny" }),
  ),
) {
  const bound = remoteTestEntry(registry, { authorizer, identitySource: auth });
  const executor = bound.executor as Executor;
  entries.set(executor, bound);
  return executor;
}

async function send(executor: Executor, options: AsyncServeOptions) {
  const app = await asyncServe(entries.get(executor)!, options);
  const response = await request(app).post("/").set("A2A-Version", "1.0")
    .set("Authorization", "Bearer alice").send({
      jsonrpc: "2.0", id: 1, method: "SendMessage", params: { message: {
        messageId: "download", role: "ROLE_USER", parts: [{ data: {} }], metadata: { skillId: skill },
      } },
    });
  expect(response.status).toEqual(200);
  return response.body.result?.task;
}

describe("hosted artifact links", () => {
  it("keeps the checked BoundEntry on the traced dispatch path after close", async () => {
    const registry = new Registry();
    const execute = vi.fn(() => ({ ...output }));
    const resolve = vi.fn(async () => artifact());
    registry.register(skill, {
      ...downloadModule(), execute, annotations: createAnnotations({ readonly: true, openWorld: false }),
    });
    const bound = compileBoundEntry(registry, {
      entryId: "a2a-artifact-entry", mode: "authorized", remote: true, audit: "required",
      allowedTargets: [skill],
    }, Executor as never, {
      auditSink: new InMemoryAuditSink(), identitySource: auth,
      authorizer: new ACLAuthorizer(new ACL({ rules: [{ callers: ["*"], targets: [skill], effect: "allow" }], defaultEffect: "deny" })),
    });
    const app = await asyncServe(bound, { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]) });
    const sendBound = (id: number) => request(app).post("/").set("A2A-Version", "1.0")
      .set("Authorization", "Bearer alice").send({
        jsonrpc: "2.0", id, method: "SendMessage", params: { message: {
          messageId: `download-${id}`, role: "ROLE_USER", parts: [{ data: {} }], metadata: { skillId: skill },
        } },
      });
    const first = await sendBound(1);
    expect(first.body.result.task.artifacts[0].parts).toContainEqual({ url, filename: "report.txt", mediaType: "text/plain" });
    await bound.close();
    const second = await sendBound(2);
    expect(second.body.result.task.status.state).toBe("TASK_STATE_CANCELED");
    expect(execute).toHaveBeenCalledTimes(1);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it("invalidates an artifact declaration when its registration is replaced", async () => {
    const registry = new Registry();
    await registry.register(skill, downloadModule());
    const executor = createExecutor(registry);
    const identity = new Identity("alice", "user");
    const capture = captureArtifactDeclaration(registry, executor, skill, identity);
    expect(capture?.isCurrent()).toBe(true);
    await registry.unregister(skill);
    expect(capture?.isCurrent()).toBe(false);
    expect(captureArtifactDeclaration(registry, executor, skill, identity)).toBeNull();
  });

  it("keeps other valid candidates when an individual reference cannot be parsed", async () => {
    const registry = new Registry();
    const field = { type: "object", "x-artifact-ref": true, "x-a2a-artifact": true };
    class Reference {
      id = "initial";
      media_type = "text/plain";
      size_bytes = 4;
    }
    const data = {
      primary: new Reference(),
      secondary: { id: "secondary", media_type: "text/plain", size_bytes: 4 },
    };
    await registry.register(skill, {
      ...downloadModule(),
      outputSchema: { type: "object", properties: { primary: field, secondary: field } },
      execute: () => data,
    });
    const capture = captureArtifactDeclaration(registry, createExecutor(registry), skill, new Identity("alice", "user"));
    expect(capture?.candidates(data)).toEqual(new Map([["secondary", [data.secondary]]]));
  });

  it("uses authenticated identity and final validated output, deduplicates and preserves structured data", async () => {
    const registry = new Registry();
    await registry.register(skill, downloadModule());
    const executor = createExecutor(registry);
    executor.addOutcomeObserver({
      observe() {
        // Step 11 OutcomeObserver is read-only and cannot mutate identity or output.
      },
    });
    const resolve = vi.fn(async (_id: string, identity: Identity) => {
      expect(identity.getAttr("claims")).toEqual({ authorized: true });
      return artifact();
    });
    const task = await send(executor, { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host.toUpperCase()]) });
    expect(task.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(task.artifacts[0].parts).toEqual([
      { data: output },
      { url, filename: "report.txt", mediaType: "text/plain" },
    ]);
    expect(resolve).toHaveBeenCalledExactlyOnceWith("initial", expect.objectContaining({ id: "alice" }));
  });

  it("keeps using a plain JSON annotation after Core compiles the schema on the first invocation", async () => {
    const registry = new Registry();
    await registry.register(skill, {
      ...downloadModule(),
      outputSchema: {
        type: "object",
        properties: { primary: { type: "string", enum: ["initial"], "x-a2a-artifact": true } },
        required: ["primary"],
      },
    });
    const executor = createExecutor(registry);
    const resolve = vi.fn(async () => artifact());
    const artifactLinks = new ArtifactLinkPolicy(resolve, [host]);
    const noPolicy = await send(executor, { auth });
    expect(noPolicy.artifacts[0].parts).toEqual([{ data: output }]);
    const task = await send(executor, { auth, artifactLinks });
    expect(task.artifacts[0].parts).toEqual([{ data: output }, { url, filename: "report.txt", mediaType: "text/plain" }]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it.each([
    { sizeBytes: 4, mediaType: "text/plain", linked: true },
    { sizeBytes: 5, mediaType: "text/plain", linked: false },
    { sizeBytes: 4, mediaType: "image/png", linked: false },
  ])("projects a canonical reference only when resolver metadata matches (%j)", async ({ sizeBytes, mediaType, linked }) => {
    const registry = new Registry();
    const data = { primary: { id: "initial", media_type: "text/plain", size_bytes: 4 } };
    await registry.register(skill, {
      ...downloadModule(),
      outputSchema: {
        type: "object",
        properties: { primary: {
          type: "object", "x-artifact-ref": true, "x-a2a-artifact": true,
          "x-media-types": ["text/plain"], "x-max-bytes": 8,
        } },
        required: ["primary"],
      },
      execute: () => data,
    });
    const resolve = vi.fn(async () => ({ ...artifact(), sizeBytes, mediaType }));
    const executor = createExecutor(registry);
    const artifactLinks = new ArtifactLinkPolicy(resolve, [host]);
    // Verify the captured declaration also survives Core's first-use schema compilation.
    const task = await send(executor, { auth, artifactLinks });
    const second = await send(executor, { auth, artifactLinks });
    const parts = [{ data }, ...(linked ? [{ url, filename: "report.txt", mediaType }] : [])];
    expect(task.artifacts[0].parts).toEqual(parts);
    expect(second.artifacts[0].parts).toEqual(parts);
    expect(resolve).toHaveBeenCalledTimes(2);
    expect(resolve).toHaveBeenCalledWith("initial", expect.objectContaining({ id: "alice" }));
  });

  it.each(["legacy", "over-limit", "ambiguous", "stale"])("withholds a canonical link after %s", async (scenario) => {
    const registry = new Registry();
    const data = { primary: { id: "initial", media_type: "text/plain", size_bytes: 4 } };
    const finalData = scenario === "legacy" ? { primary: "initial" } : scenario === "over-limit"
      ? { primary: { ...data.primary, size_bytes: 9 } } : data;
    const module = {
      ...downloadModule(),
      outputSchema: {
        type: "object",
        properties: { primary: { "x-artifact-ref": true, "x-a2a-artifact": true, "x-max-bytes": 8 } },
        ...(scenario === "ambiguous" ? { allOf: [{}] } : {}),
      },
      execute: () => finalData,
    };
    await registry.register(skill, module);
    const resolve = vi.fn(async () => {
      if (scenario === "stale") {
        await registry.unregister(skill);
        await registry.register(skill, module);
      }
      return { ...artifact(), sizeBytes: scenario === "over-limit" ? 9 : 4 };
    });
    const task = await send(createExecutor(registry), {
      auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]),
    });
    if (scenario === "legacy" || scenario === "over-limit") {
      expect(task.status.state).toEqual("TASK_STATE_FAILED");
      expect(task.artifacts ?? []).toEqual([]);
    } else {
      expect(task.artifacts[0].parts).toEqual([{ data: finalData }]);
    }
    expect(resolve).toHaveBeenCalledTimes(scenario === "stale" ? 1 : 0);
  });

  it.each([false, true])("resolves duplicate canonical IDs once and uses the matching declaration (denied %s)", async (denied) => {
    const registry = new Registry();
    const field = { type: "object", "x-artifact-ref": true, "x-a2a-artifact": true };
    const primary = { id: "initial", media_type: "text/plain", size_bytes: 5 };
    const data = { primary, duplicate: { ...primary, size_bytes: 4 } };
    await registry.register(skill, {
      ...downloadModule(),
      outputSchema: { type: "object", properties: { primary: field, duplicate: { ...field } } },
      execute: () => data,
    });
    const resolve = vi.fn(async () => denied ? null : artifact());
    const task = await send(createExecutor(registry), { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]) });
    const links = denied ? [] : [{ url, filename: "report.txt", mediaType: "text/plain" }];
    expect(task.artifacts[0].parts).toEqual([{ data }, ...links]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it("keeps links on the settled success and preserves audited execution failures", async () => {
    const registry = new Registry();
    const resolve = vi.fn(async () => artifact());
    const artifactLinks = new ArtifactLinkPolicy(resolve, [host]);
    await registry.register(skill, downloadModule());
    const invalidExec = createExecutor(registry);
    invalidExec.addOutcomeObserver({
      observe() {
        // Read-only observer cannot rewrite validated output.
      },
    });
    const invalid = await send(invalidExec, { auth, artifactLinks });
    expect(invalid.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(invalid.artifacts[0].parts).toEqual([
      { data: output }, { url, filename: "report.txt", mediaType: "text/plain" },
    ]);

    await registry.unregister(skill);
    await registry.register(skill, { ...downloadModule(), execute() { throw new Error("module failure"); } });
    const recoveredExec = createExecutor(registry);
    recoveredExec.addOutcomeObserver({
      observe() {
        // Read-only observer cannot swallow module execution failures.
      },
    });
    const recovered = await send(recoveredExec, { auth, artifactLinks });
    expect(recovered.status.state).toEqual("TASK_STATE_FAILED");
    expect(recovered.artifacts ?? []).toEqual([]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it("keeps outputs whose declarations can also apply sensitive annotations as data only", async () => {
    const registry = new Registry();
    await registry.register(skill, {
      ...downloadModule(),
      outputSchema: {
        type: "object",
        properties: { primary: { type: "string", "x-a2a-artifact": true } },
        allOf: [{ properties: { primary: { "x-sensitive": true } } }],
      },
    });
    const resolve = vi.fn(async () => artifact());
    const task = await send(createExecutor(registry), { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]) });
    expect(task.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(task.artifacts[0].parts).toEqual([{ data: output }]);
    expect(resolve).not.toHaveBeenCalled();
  });

  it("leaves a successful result intact if the resolver stalls beyond the host deadline", async () => {
    const registry = new Registry();
    await registry.register(skill, downloadModule());
    const resolve = vi.fn(() => new Promise<HostedArtifact>(() => undefined));
    const task = await send(createExecutor(registry), {
      auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]), executionTimeout: 0.15,
    });
    expect(task.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(task.artifacts[0].parts).toEqual([{ data: output }]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it.each([
    {}, { url: `http://${host}/file` }, { url: `https://${host}.other.test/file` },
    { url: `https://user@${host}/file` }, { url: `https://${host}:444/file` },
    { url: `https://${host}/file#fragment` }, { url: `https://${host}\\@other.test/file` },
    { expiresAt: 1 }, { expiresAt: Infinity }, { sizeBytes: 9 }, { sizeBytes: -1 },
    { filename: "../file" }, { mediaType: "text/plain; charset=utf-8" },
  ])("omits unsafe metadata and treats resolver failures as optional (%j)", async (override) => {
    const registry = new Registry();
    await registry.register(skill, downloadModule());
    const resolve = vi.fn(async () => {
      if (!Object.keys(override).length) throw new Error("private resolver error");
      return { ...artifact(), ...override };
    });
    const task = await send(createExecutor(registry), { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host], { maxBytes: 8 }) });
    expect(task.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(task.artifacts[0].parts).toEqual([{ data: output }]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it("does not resolve anonymous, streaming, ACL-denied or approval-denied calls", async () => {
    const resolve = vi.fn(async () => artifact());
    const artifactLinks = new ArtifactLinkPolicy(resolve, [host]);
    const registry = new Registry();
    await registry.register(skill, downloadModule());
    await expect(asyncServe(entries.get(createExecutor(registry))!, { artifactLinks })).rejects.toThrow("authenticated requests");

    const denied = await send(createExecutor(registry, new ACLAuthorizer(new ACL([], "deny"))), { auth, artifactLinks });
    expect(denied.status.state).toEqual("TASK_STATE_REJECTED");
    expect(denied.artifacts ?? []).toEqual([]);

    await registry.unregister(skill);
    await registry.register(skill, { ...downloadModule(), annotations: { requiresApproval: true } });
    const approval = await send(createExecutor(registry), { auth, artifactLinks });
    expect(approval.status.state).toEqual("TASK_STATE_REJECTED");
    expect(approval.artifacts ?? []).toEqual([]);

    await registry.unregister(skill);
    await registry.register(skill, {
      ...downloadModule(), [STREAMING_MARKER]: true,
      async *stream() { yield output; },
    });
    const streamed = await send(createExecutor(registry), { auth, artifactLinks });
    expect(streamed.artifacts[0].parts).toEqual([{ data: output }]);
    expect(resolve).not.toHaveBeenCalled();
  });

  it("withholds resolver output if the trusted module instance is re-registered", async () => {
    const registry = new Registry();
    const module = downloadModule();
    await registry.register(skill, module);
    const resolve = vi.fn(async () => {
      await registry.unregister(skill);
      await registry.register(skill, module);
      return artifact();
    });
    const task = await send(createExecutor(registry), { auth, artifactLinks: new ArtifactLinkPolicy(resolve, [host]) });
    expect(task.status.state).toEqual("TASK_STATE_COMPLETED");
    expect(task.artifacts[0].parts).toEqual([{ data: output }]);
    expect(resolve).toHaveBeenCalledTimes(1);
  });
});
