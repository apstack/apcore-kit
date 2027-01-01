import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import {
  CallbackAuthorizer, type Context, Executor, Identity, InMemoryAuditSink, ModuleError, Registry, createAnnotations,
} from "apcore-js";
import request from "supertest";
import { expect, it, onTestFinished } from "vitest";
import { asyncServe } from "../../src/a2a/serve.js";
import { runCli } from "../../src/cli/embedded.js";
import { identityStorage } from "../../src/mcp/auth/storage.js";
import { MCPServerFactory } from "../../src/mcp/server/factory.js";
import { ExecutionRouter } from "../../src/mcp/server/router.js";

const moduleId = "example.greet";
const description = "Greet a named guest";
const inputSchema = {
  type: "object", required: ["name"], additionalProperties: false,
  properties: { name: { type: "string", minLength: 2 } },
};
const outputSchema = {
  type: "object", required: ["greeting"], additionalProperties: false,
  properties: { greeting: { type: "string" } },
};

async function connect() {
  const registry = new Registry();
  const calls: string[] = [];
  await registry.register(moduleId, {
    description, inputSchema, outputSchema,
    annotations: createAnnotations({ readonly: true, openWorld: false }),
    execute({ name }: Record<string, unknown>, context: Context) {
      calls.push(context.identity?.id ?? "unknown");
      if (name === "Missing") throw new ModuleError("GUEST_NOT_FOUND", "Unknown guest");
      return { greeting: `Hello, ${name}` };
    },
  });
  const auditSink = new InMemoryAuditSink();
  const authorizer = new CallbackAuthorizer(
    ({ inputs }) => {
      if (inputs?.name === "Denied") return { verdict: "deny" };
      if (inputs?.name === "Approval") return { verdict: "require_approval" };
      return { verdict: "allow" };
    },
    () => ({ visible: true, accessHint: "conditional" }),
  );
  const governance = { authorizer, auditSink };
  const executor = new Executor({ registry, ...governance });
  const app = await asyncServe(registry, {
    governance,
    auth: {
      authenticate: headers => headers.authorization === "Bearer fixture" ? new Identity("agent") : null,
      securitySchemes: () => ({ bearer: { type: "http", scheme: "bearer" } }),
    },
  });
  const factory = new MCPServerFactory();
  const server = factory.createServer();
  const router = new ExecutionRouter(executor);
  factory.registerHandlers(server, factory.buildTools(registry), router);
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: "projection-test", version: "1" });
  onTestFinished(async () => { await client.close(); await server.close(); });
  await server.connect(serverTransport);
  await client.connect(clientTransport);
  const cli = { registry, executor, stripPrefix: "example" };

  async function invoke(name: string) {
    const command = await runCli(cli, ["--identity-id", "operator", "greet", "--name", name]);
    const tool = await identityStorage.run(new Identity("model"), () =>
      client.callTool({ name: moduleId, arguments: { name } }));
    const response = await request(app).post("/").set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({
      jsonrpc: "2.0", id: 1, method: "SendMessage",
      params: { message: {
        messageId: "greeting", role: "ROLE_USER", parts: [{ data: { name } }], metadata: { skillId: moduleId },
      } },
    });
    const outcomes = auditSink.records.filter(record => record.phase === "outcome");
    expect(outcomes).toHaveLength(3);
    expect(outcomes.map(r => r.moduleId)).toEqual([moduleId, moduleId, moduleId]);
    expect(outcomes.map(r => r.identity?.id)).toEqual(["operator", "model", "agent"]);
    return { command, tool, task: response.body.result?.task, outcomes };
  }
  return { cli, client, app, calls, invoke };
}

it("discovers the same module, description and contract through three projections", async () => {
  const { cli, client, app, calls } = await connect();
  const help = await runCli(cli, ["greet", "--help"]);
  expect(help.result).toMatchObject({ moduleId, description, inputSchema, outputSchema, annotations: { readonly: true } });
  const { tools } = await client.listTools();
  expect(tools).toMatchObject([{
    name: moduleId, description, inputSchema, outputSchema, annotations: { readOnlyHint: true },
  }]);
  const card = await request(app).get("/.well-known/agent-card.json").expect(200);
  expect(card.body.skills).toEqual([]);
  const extended = await request(app).post("/").set("A2A-Version", "1.0").set("Authorization", "Bearer fixture").send({
    jsonrpc: "2.0", id: 2, method: "GetExtendedAgentCard", params: {},
  });
  expect(extended.body.result.skills).toMatchObject([{
    id: moduleId, description, tags: expect.arrayContaining(["apcore:readonly"]),
    inputModes: ["application/json"], outputModes: ["application/json"],
  }]);
  await request(app).post("/").send({}).expect(401);
  expect(calls).toEqual([]);
});

it("delivers identical output and passes each caller identity to the same handler", async () => {
  const { invoke, calls } = await connect();
  const { command, tool, task, outcomes } = await invoke("Alice");
  const result = { greeting: "Hello, Alice" };
  expect(command).toMatchObject({ moduleId, ok: true, exitCode: 0, result });
  expect(tool.structuredContent).toEqual(result);
  expect(task.status.state).toBe("TASK_STATE_COMPLETED");
  expect(task.artifacts[0].parts).toEqual([{ data: result }]);
  expect(calls).toEqual(["operator", "model", "agent"]);
  for (const outcome of outcomes) {
    expect(outcome).toMatchObject({ outcome: "ok", executionState: "executed", authVerdict: "allow" });
  }
});

it.each([
  ["A", "SCHEMA_VALIDATION_ERROR", 45, "minLength", "TASK_STATE_FAILED", "minLength"],
  ["Denied", "ACL_DENIED", 77, "Access denied", "TASK_STATE_REJECTED", "Access denied"],
  ["Approval", "APPROVAL_DENIED", 46, "Approval denied", "TASK_STATE_REJECTED", "Approval denied"],
  ["Missing", "GUEST_NOT_FOUND", 1, "Unknown guest", "TASK_STATE_FAILED", "Internal server error"],
] as const)("projects %s as the same audited %s across all three surfaces", async (
  name, code, exitCode, toolMessage, state, agentMessage,
) => {
  const { invoke, calls } = await connect();
  const { command, tool, task, outcomes } = await invoke(name);
  expect(command).toMatchObject({ moduleId, ok: false, exitCode, result: { error: true, code } });
  expect(tool).toMatchObject({ isError: true, content: [{ type: "text", text: expect.stringContaining(toolMessage) }] });
  expect(task.status.state).toBe(state);
  expect(task.status.message.parts[0].text).toContain(agentMessage);
  const dispatched = code === "GUEST_NOT_FOUND";
  expect(calls).toEqual(dispatched ? ["operator", "model", "agent"] : []);
  for (const outcome of outcomes) {
    expect(outcome).toMatchObject({ errorCode: code, executionState: dispatched ? "executed" : "not_executed" });
    if (code === "APPROVAL_DENIED") expect(outcome.approvalStatus).toBe("rejected");
    if (code === "ACL_DENIED") expect(outcome.authVerdict).toBe("deny");
  }
});
