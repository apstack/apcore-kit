// Run in an isolated ESM consumer with the candidate Core and Kit tarballs and full peers installed.
import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import express from "express";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import {
  APCore, AllowAllAuthorizer, CallbackAuthorizer, Context,
  Executor, Identity, InMemoryApprovalHandler, InMemoryAuditSink, Registry,
} from "apcore-js";
import { compileBoundEntry } from "apcore-js/runtime";
import { createCli } from "apcore-kit/cli/embedded";
import { ExecutionRouter, MCPServerFactory } from "apcore-kit/mcp";

async function cliAndMcp() {
  let failTerminalAudit = false;
  let calls = 0;
  class HostAudit extends InMemoryAuditSink {
    async record(record) {
      if (failTerminalAudit && record.phase === "outcome") return { acknowledged: false };
      return super.record(record);
    }
  }
  const auditSink = new HostAudit();
  const core = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink });
  await core.register("notes.read", {
    description: "Read a note",
    inputSchema: { type: "object", properties: { note: { type: "string" } }, required: ["note"] },
    outputSchema: { type: "object", properties: { note: { type: "string" } }, required: ["note"] },
    execute: ({ note }) => { calls++; return { note }; },
  });
  const results = [];
  const cli = createCli({
    registry: core.registry, executor: core.executor, progName: "notes",
    apcli: true, printResult: false, onResult: output => results.push(output),
  });
  assert.match(cli.helpInformation(), /notes/);
  await cli.parseAsync(["apcli", "exec", "notes.read", "--input", '{"note":"sample"}'], { from: "user" });
  assert.deepEqual(results, [{ note: "sample" }]);

  const factory = new MCPServerFactory();
  const server = factory.createServer();
  factory.registerHandlers(server, factory.buildTools(core.registry), new ExecutionRouter(core.executor));
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: "notes-host", version: "1" });
  try {
    await server.connect(serverTransport);
    await client.connect(clientTransport);
    assert.ok((await client.listTools()).tools.some(tool => tool.name === "notes.read"));
    const result = await client.callTool({ name: "notes.read", arguments: { note: "sample" } });
    assert.equal(result.isError ?? false, false);
    assert.deepEqual(result.structuredContent, results[0]);
    assert.equal(auditSink.records.filter(record => record.outcome === "ok").length, 2);
    failTerminalAudit = true;
    const failed = await client.callTool({ name: "notes.read", arguments: { note: "sample" } });
    assert.equal(failed.isError, true);
    const recovery = failed._meta.apcore.recovery;
    assert.equal(recovery.error_code, "AUDIT_POST_COMMIT_FAILED");
    assert.equal(recovery.execution_state, "executed");
    assert.equal(recovery.retryable, false);
    assert.equal(calls, 3);
  } finally {
    await client.close();
    await server.close();
    await core.shutdown();
  }
}

async function httpAndFileApproval() {
  const dir = await mkdtemp(join(tmpdir(), "apcore-host-"));
  const approvalPath = join(dir, "approved.json");
  const evidencePath = join(dir, "evidence.json");
  const token = randomBytes(32).toString("hex");
  const identity = new Identity("notes-operator", "user");
  const auditSink = new InMemoryAuditSink();
  const registry = new Registry();
  let dispatched = 0;

  class FileApproval extends InMemoryApprovalHandler {
    async requestApproval(request) {
      const expected = JSON.parse(await readFile(approvalPath, "utf8"));
      if (request.context?.identity?.id !== expected.subject || request.arguments.note !== expected.note) {
        return { status: "rejected" };
      }
      return super.requestApproval(request);
    }
  }

  await registry.register("notes.health", {
    description: "Check the host status",
    annotations: { readonly: true },
    inputSchema: { type: "object", additionalProperties: false },
    outputSchema: { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] },
    execute: () => ({ ok: true }),
  });
  await registry.register("notes.archive", {
    description: "Archive a note",
    inputSchema: { type: "object", properties: { note: { type: "string" } }, required: ["note"] },
    outputSchema: { type: "object", properties: { note: { type: "string" } }, required: ["note"] },
    async execute({ note }) {
      try {
        await writeFile(evidencePath, JSON.stringify({ note }), { flag: "wx", mode: 0o600 });
        dispatched++;
      } catch (error) {
        if (error.code !== "EEXIST") throw error;
        assert.deepEqual(JSON.parse(await readFile(evidencePath, "utf8")), { note });
      }
      return { note };
    },
  });

  const entry = compileBoundEntry(registry, {
    mode: "authorized", remote: true, audit: "required", hasIdentitySource: true,
  }, Executor, {
    authorizer: new CallbackAuthorizer(request => {
      if (request.context.identity?.id !== identity.id) return { verdict: "deny" };
      return { verdict: request.moduleId === "notes.health" ? "allow" : "require_approval" };
    }),
    approvalHandler: new FileApproval("approved"),
    auditSink,
  });
  await writeFile(approvalPath, JSON.stringify({ subject: identity.id, note: "approved" }), { mode: 0o600 });
  const app = express();
  app.use(express.json());
  function dispatch(moduleId, inputs) {
    return async (request, response) => {
      if (request.get("authorization") !== `Bearer ${token}`) {
        response.sendStatus(401);
        return;
      }
      try {
        response.json(await entry.call(moduleId, inputs(request), Context.create(identity)));
      } catch (error) {
        response.status(error.code === "APPROVAL_DENIED" ? 403 : 500).json({ code: error.code });
      }
    };
  }
  app.get("/notes/health", dispatch("notes.health", () => ({})));
  app.post("/notes/archive", dispatch("notes.archive", request => request.body));
  const server = app.listen(0, "127.0.0.1");
  await once(server, "listening");
  const url = `http://127.0.0.1:${server.address().port}/notes/archive`;
  async function invoke(note, bearer) {
    return fetch(url, {
      method: "POST",
      headers: { authorization: `Bearer ${bearer}`, "content-type": "application/json" },
      body: JSON.stringify({ note }),
    });
  }
  try {
    assert.equal((await invoke("approved", "wrong")).status, 401);
    assert.equal((await invoke("wrong-note", token)).status, 403);
    assert.equal(dispatched, 0);
    const approved = await invoke("approved", token);
    assert.equal(approved.status, 200);
    assert.deepEqual(await approved.json(), { note: "approved" });
    assert.deepEqual(JSON.parse(await readFile(evidencePath, "utf8")), { note: "approved" });
    assert.deepEqual(await (await invoke("approved", token)).json(), { note: "approved" });
    assert.equal(dispatched, 1);
    assert.equal(auditSink.records.filter(record => record.outcome === "ok").length, 2);
    const diagnostic = await fetch(new URL("/notes/health", url), {
      headers: { authorization: `Bearer ${token}` },
    });
    assert.equal(diagnostic.status, 200);
    assert.deepEqual(await diagnostic.json(), { ok: true });
    assert.ok(auditSink.records.some(record => record.errorCode === "APPROVAL_DENIED"));
  } finally {
    await new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
    entry.close();
    await rm(dir, { recursive: true, force: true });
  }
}

await cliAndMcp();
console.log("CLI and MCP agree on the governed call and audit");
await httpAndFileApproval();
console.log("Express verified request identity, file approval and evidence");
