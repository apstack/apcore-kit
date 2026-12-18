import { remoteTestEntry } from "../../fixtures/remote-entry.js";
import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { inputRequired } from "@modelcontextprotocol/server";
import { Client as LegacyClient } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport as LegacyTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { ElicitRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import { Executor, Identity, InMemoryAuditSink, Registry } from "apcore-js";
import { ACL, ACLAuthorizer } from "apcore-kit/config";
import { expect, it, vi } from "vitest";
import { APCoreMCP, type MultiRoundHandler, type MultiRoundOptions } from "../../../src/mcp/index.js";
import { stdioCoreEnv, stdioNodeArgs } from "../fixtures/stdio-node-args.js";

const question = inputRequired.elicit({
  message: "Enter a word",
  requestedSchema: { type: "object", properties: { word: { type: "string" } }, required: ["word"] },
});
const user = new Identity("alice", "user", ["reader", "operator"]);
const requests = { answer: question };

async function fixture(multiRound: MultiRoundOptions | undefined, run: (base: URL, execute: ReturnType<typeof vi.fn>) => Promise<void>) {
  const registry = new Registry();
  const execute = vi.fn(async (args: Record<string, unknown>) => args);
  await registry.register("example.echo", {
    description: "Echo the provided text",
    documentation: "# Echo documentation",
    inputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
    outputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
    execute,
  }, "1.0.0");
  const executor = remoteTestEntry(registry, { auditSink: new InMemoryAuditSink(), authorizer: new ACLAuthorizer(new ACL([
    { effect: "allow", callers: ["@external"], targets: ["example.echo"], conditions: { roles: ["reader"] } },
  ], "deny")) });
  const app = await new APCoreMCP(executor, {
    multiRound,
    async: false,
    authenticator: {
      authenticate: async (headers) => {
        switch (headers.authorization) {
          case "Bearer alice": return user;
          case "Bearer bob": return new Identity("bob", "user", ["reader"]);
          case "Bearer alice-narrow": return new Identity("alice", "user", ["reader"]);
          case "Bearer denied": return new Identity("denied", "user", []);
          default: return null;
        }
      },
    },
  }).asyncServe();
  const server = createServer(app.handler);
  try {
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    await run(new URL(`http://127.0.0.1:${(server.address() as AddressInfo).port}/mcp`), execute);
  } finally {
    await app.close();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
}

function rawCall(base: URL) {
  let id = 0;
  return async (params: Record<string, unknown>, principal = "alice", method = "tools/call") => {
    const reply = await fetch(base, {
      method: "POST",
      headers: {
        Accept: "application/json, text/event-stream",
        Authorization: `Bearer ${principal}`,
        "Content-Type": "application/json",
        "MCP-Protocol-Version": "2026-07-28",
        "Mcp-Method": method,
        "Mcp-Name": String(params.name ?? params.uri),
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params: { ...params, _meta: {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {} } },
        ...(params._meta as Record<string, unknown> | undefined),
      } } }),
    });
    const text = await reply.text();
    return JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data: "))!.slice(6));
  };
}

it("drives two tool rounds and a resource round through the official v2 HTTP client", async () => {
  const tools: MultiRoundHandler = ({ state, inputResponses }) => {
    if (!state) return { type: "input_required", state: { step: 1 }, inputRequests: requests };
    const response = inputResponses.answer as { action: string; content?: { word?: string } } | undefined;
    if (response?.action !== "accept" || typeof response.content?.word !== "string") throw new Error("Expected validated input");
    if (state.step === 1) return { type: "input_required", state: { step: 2, first: response.content.word }, inputRequests: requests };
    return { type: "complete", arguments: { text: `${state.first} ${response.content.word}` } };
  };
  const resource: MultiRoundHandler = ({ state }) => state ? { type: "complete" }
    : { type: "input_required", state: { step: 1 }, inputRequests: requests };
  await fixture({ tools: { "example.echo": tools }, resources: { "docs://example.echo": resource } }, async (base, execute) => {
    const client = new Client({ name: "rounds", version: "1" }, {
      capabilities: { elicitation: { form: {} } },
      versionNegotiation: { mode: { pin: "2026-07-28" } },
    });
    const responses = ["first", "second", "resource"];
    client.setRequestHandler("elicitation/create", () => {
      expect(execute).toHaveBeenCalledTimes(responses.length === 1 ? 1 : 0);
      return { action: "accept", content: { word: responses.shift()! } };
    });
    try {
      await client.connect(new StreamableHTTPClientTransport(base, { requestInit: { headers: { Authorization: "Bearer alice" } } }));
      expect((await client.callTool({ name: "example.echo", arguments: { text: "ignored" } })).structuredContent)
        .toEqual({ text: "first second" });
      expect(execute).toHaveBeenCalledOnce();
      expect((await client.readResource({ uri: "docs://example.echo" })).contents)
        .toMatchObject([{ uri: "docs://example.echo", text: "# Echo documentation" }]);
      expect(responses).toEqual([]);
    } finally {
      await client.close();
    }
  });
});

it("binds state to the input, authority, origin method and version before claiming it once", async () => {
  const handler = vi.fn<MultiRoundHandler>(({ state }) => state ? { type: "complete" }
    : { type: "input_required", state: { secret: "private checkpoint" }, inputRequests: requests });
  await fixture({ tools: { "example.echo": handler }, resources: { "docs://example.echo": handler } }, async (base, execute) => {
    const call = rawCall(base);
    const params = { name: "example.echo", arguments: { text: "same" } };
    const initial = await call(params);
    const state = initial.result.requestState;
    expect(initial.result).toMatchObject({ resultType: "input_required", inputRequests: requests });
    expect(JSON.stringify(initial)).not.toContain("private checkpoint");
    const retry = { ...params, requestState: state, inputResponses: { answer: { action: "accept", content: { word: "supply" } } } };
    for (const reply of [
      await call({ ...retry, requestState: state + "a" }),
      await call(retry, "bob"),
      await call(retry, "alice-narrow"),
      await call({ ...retry, arguments: { text: "different" } }),
      await call({ ...retry, _meta: { apcore: { version: "3" } } }),
      await call({ uri: "docs://example.echo", requestState: state }, "alice", "resources/read"),
      await call({ ...params, inputResponses: retry.inputResponses }),
      await call({ ...retry, inputResponses: { answer: { action: "unexpected" } } }),
      await call({ ...retry, inputResponses: { answer: { action: "accept", content: { word: 42 } } } }),
      await call(params, "denied"),
    ]) expect(reply.error?.code).toBe(-32602);
    expect(handler).toHaveBeenCalledOnce();
    expect(execute).not.toHaveBeenCalled();
    const replies = await Promise.all([call(retry), call(retry)]);
    expect(replies.filter(reply => reply.error?.code === -32602)).toHaveLength(1);
    expect(replies.filter(reply => reply.result?.structuredContent?.text === "same")).toHaveLength(1);
    expect(execute).toHaveBeenCalledOnce();
  });
});

it("expires states, enforces the round cap and rejects stray state when unconfigured", async () => {
  const handler: MultiRoundHandler = () => ({ type: "input_required", state: { pending: true } });
  const params = { name: "example.echo", arguments: { text: "same" } };
  await fixture({ tools: { "example.echo": handler }, ttlMs: 30 }, async (base, execute) => {
    const call = rawCall(base);
    const initial = await call(params);
    expect(initial.result.resultType).toBe("input_required");
    await new Promise(resolve => setTimeout(resolve, 60));
    expect((await call({ ...params, requestState: initial.result.requestState })).error.code).toBe(-32602);
    expect(execute).not.toHaveBeenCalled();
  });
  await fixture({ tools: { "example.echo": handler }, maxRounds: 1 }, async (base, execute) => {
    const call = rawCall(base);
    const initial = await call(params);
    expect((await call({ ...params, requestState: initial.result.requestState })).error)
      .toMatchObject({ code: -32602, message: expect.stringContaining("limit") });
    expect(execute).not.toHaveBeenCalled();
  });
  await fixture(undefined, async (base, execute) => {
    const call = rawCall(base);
    expect((await call({ ...params, requestState: "unexpected" })).error.code).toBe(-32602);
    expect((await call({ ...params, inputResponses: { answer: { action: "decline" } } })).error.code).toBe(-32602);
    expect(execute).not.toHaveBeenCalled();
  });
});

it("passes only the outstanding input responses and rotates state when the handler re-asks", async () => {
  const handler: MultiRoundHandler = ({ inputResponses }) => {
    expect(Object.keys(inputResponses).every(key => key === "answer")).toBe(true);
    return Object.hasOwn(inputResponses, "answer") ? { type: "complete" } : { type: "input_required", inputRequests: requests };
  };
  await fixture({ tools: { "example.echo": handler } }, async (base, execute) => {
    const call = rawCall(base);
    const params = { name: "example.echo", arguments: { text: "same" } };
    const initial = await call(params);
    const repeated = await call({ ...params, requestState: initial.result.requestState,
      inputResponses: { extra: { action: "decline" } } });
    expect(repeated.result.requestState).not.toBe(initial.result.requestState);
    expect(repeated.result.inputRequests).toEqual(requests);
    expect((await call({ ...params, requestState: initial.result.requestState })).error.code).toBe(-32602);
    const last = await call({ ...params, requestState: repeated.result.requestState,
      inputResponses: { extra: { action: "decline" }, answer: { action: "accept", content: { word: "word" } } } });
    expect(last.result.structuredContent).toEqual({ text: "same" });
    expect(execute).toHaveBeenCalledOnce();
  });
});

it("runs opted-in preflight through the v1 compatibility HTTP transport", async () => {
  const preflight: MultiRoundHandler = ({ round, inputResponses }) => round === 0
    ? { type: "input_required", inputRequests: requests }
    : { type: "complete", arguments: { text: (inputResponses.answer as { content: { word: string } }).content.word } };
  await fixture({ tools: { "example.echo": preflight } }, async (base, execute) => {
    const client = new LegacyClient({ name: "legacy", version: "1" }, { capabilities: { elicitation: { form: {} } } });
    const respond = vi.fn(async () => ({ action: "accept" as const, content: { word: "legacy answer" } }));
    client.setRequestHandler(ElicitRequestSchema, respond);
    try {
      await client.connect(new LegacyTransport(base, { requestInit: { headers: { Authorization: "Bearer alice" } } }));
      const result = await client.callTool({ name: "example.echo", arguments: { text: "same" } });
      expect(result.structuredContent).toEqual({ text: "legacy answer" });
      expect(respond).toHaveBeenCalledOnce();
      expect(execute).toHaveBeenCalledOnce();
    } finally {
      await client.close();
    }
  });
});

it.each(["2026-07-28", "2025-11-25"])("serves multi-round through an actual %s stdio subprocess", async (revision) => {
  const client = new Client({ name: "stdio-rounds", version: "1" }, {
    capabilities: { elicitation: { form: {} } },
    versionNegotiation: { mode: revision === "2025-11-25" ? "legacy" : { pin: revision } },
  });
  const respond = vi.fn(() => ({ action: "accept" as const, content: { word: "stdio answer" } }));
  client.setRequestHandler("elicitation/create", respond);
  try {
    await client.connect(new StdioClientTransport({ command: process.execPath,
      args: stdioNodeArgs("tests/mcp/fixtures/stdio-multi-round.ts"), env: stdioCoreEnv(), stderr: "ignore" }));
    expect((await client.callTool({ name: "example.echo", arguments: { text: "original" } })).structuredContent)
      .toEqual({ text: "stdio answer" });
    expect(respond).toHaveBeenCalledOnce();
  } finally {
    await client.close();
  }
}, 15_000);
