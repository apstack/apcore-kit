import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { PassThrough } from "node:stream";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import type { Transport } from "@modelcontextprotocol/sdk/shared/transport.js";
import { CallToolRequestSchema, type JSONRPCMessage } from "@modelcontextprotocol/sdk/types.js";
import { AllowAllAuthorizer, Executor, Identity, InMemoryAuditSink, Registry, type Context } from "apcore-js";
import { ACL, ACLAuthorizer } from "apcore-kit/config";
import { expect, it, vi } from "vitest";

import { MCPServerFactory } from "../../../src/mcp/server/factory.js";
import { ExecutionRouter } from "../../../src/mcp/server/router.js";
import { TransportManager } from "../../../src/mcp/server/transport.js";
import { loadFixture, skipMessage } from "../conformance-fixtures.js";

interface CancellationCase {
  id: string;
  transport: "stdio" | "streamable-http";
  target: string;
  peer: string;
  expected: { cancelled: string; peer_result: { name: string } };
}

const fixtureName = "request_cancellation.json";
const fixture = loadFixture<{ test_cases: CancellationCase[] }>(fixtureName);

function callId(messages: JSONRPCMessage[], name: string) {
  for (const message of messages) {
    const call = CallToolRequestSchema.safeParse(message);
    if (call.success && call.data.params.arguments?.name === name && "id" in message) {
      return message.id;
    }
  }
  throw new Error(`tools/call for ${name} was not sent`);
}

if (fixture === null) {
  it.skip(skipMessage(fixtureName), () => {});
} else {
  it.each(fixture.test_cases)("$id", async (testCase) => {
    const separateSession = testCase.transport === "streamable-http";
    const bothStarted = Promise.withResolvers<void>();
    const firstExit = Promise.withResolvers<{ name: string; cancelled: boolean }>();
    const release = Promise.withResolvers<void>();
    const started = new Set<string>();
    const exits: { name: string; cancelled: boolean }[] = [];
    const registry = new Registry();
    await registry.register("test.gated", {
      description: "Wait for cancellation or the test gate",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
      async execute(inputs: Record<string, unknown>, context: Context) {
        const name = inputs.name as string;
        const token = context.cancelToken;
        if (!token) throw new Error(`Missing invocation cancel token for ${name}`);
        const aborted = Promise.withResolvers<void>();
        const onAbort = () => aborted.resolve();
        context.signal.addEventListener("abort", onAbort, { once: true });
        started.add(name);
        if (started.size === 2) bothStarted.resolve();
        try {
          await Promise.race([aborted.promise, release.promise]);
          return { name };
        } finally {
          context.signal.removeEventListener("abort", onAbort);
          const exit = { name, cancelled: token.isCancelled };
          exits.push(exit);
          firstExit.resolve(exit);
        }
      },
    } as never);
    const factory = new MCPServerFactory();
    const tools = factory.buildTools(registry as never);
    const acl = separateSession
      ? new ACL([{ callers: ["@external"], targets: ["test.gated"], effect: "allow", conditions: { scopes: ["call"] } }])
      : null;
    const router = new ExecutionRouter(new Executor({
      registry,
      governed: true,
      authorizer: acl ? new ACLAuthorizer(acl) : new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    }) as never);
    function newServer() {
      const server = factory.createServer();
      factory.registerHandlers(server, tools, router);
      return server;
    }

    const targetClient = new Client({ name: "target-client", version: "1" });
    const peerClient = separateSession ? new Client({ name: "peer-client", version: "1" }) : targetClient;
    let closeTransport: (() => Promise<void>) | undefined;
    const timedOut = Promise.withResolvers<never>();
    const deadline = setTimeout(() => timedOut.reject(new Error(`Timed out running ${testCase.id}`)), 8_000);
    void timedOut.promise.catch(() => undefined);
    const withinDeadline = <T>(operation: Promise<T>) => Promise.race([operation, timedOut.promise]);
    try {
      let targetTransport: Transport;
      let peerTransport: typeof targetTransport;
      if (separateSession) {
        const manager = new TransportManager();
        manager.setAuthenticator({
          authenticate: async () => new Identity("conformance", "user", [], {}, { scopes: ["call"] }),
        });
        manager.setScopedServerFactory(newServer);
        const app = await manager.buildStreamableHttpApp(newServer());
        const http = createServer(app.handler);
        closeTransport = async () => {
          await app.close();
          http.closeAllConnections();
          await new Promise<void>((resolve) => http.close(() => resolve()));
        };
        http.listen(0, "127.0.0.1");
        await once(http, "listening");
        const url = new URL(`http://127.0.0.1:${(http.address() as AddressInfo).port}/mcp`);
        targetTransport = new StreamableHTTPClientTransport(url);
        peerTransport = new StreamableHTTPClientTransport(url);
      } else {
        const stdin = new PassThrough();
        const stdout = new PassThrough();
        const server = newServer();
        closeTransport = async () => {
          await server.close();
          stdin.destroy();
          stdout.destroy();
        };
        await server.connect(new StdioServerTransport(stdin, stdout));
        // Both ends frame and parse newline-delimited JSON-RPC over the paired streams.
        targetTransport = peerTransport = new StdioServerTransport(stdout, stdin);
      }

      const targetSends = vi.spyOn(targetTransport, "send");
      const peerSends = separateSession ? vi.spyOn(peerTransport, "send") : targetSends;
      await withinDeadline(targetClient.connect(targetTransport));
      if (separateSession) {
        await withinDeadline(peerClient.connect(peerTransport));
        expect(peerTransport.sessionId).toBeDefined();
        expect(peerTransport.sessionId).not.toEqual(targetTransport.sessionId);
      }

      const controller = new AbortController();
      const cancellation = new Error("cancel the target request");
      const target = targetClient.callTool({ name: "test.gated", arguments: { name: testCase.target } }, undefined, {
        signal: controller.signal,
      }).catch((error: unknown) => error);
      const peer = peerClient.callTool({ name: "test.gated", arguments: { name: testCase.peer } });
      void peer.catch(() => undefined);
      await withinDeadline(bothStarted.promise);
      expect(started).toEqual(new Set([testCase.target, testCase.peer]));
      const targetId = callId(targetSends.mock.calls.map(([message]) => message), testCase.target);
      const peerId = callId(peerSends.mock.calls.map(([message]) => message), testCase.peer);
      expect(targetId === peerId).toBe(separateSession);

      controller.abort(cancellation);
      expect(await withinDeadline(target)).toMatchObject({ message: expect.stringContaining(cancellation.message) });
      expect(await withinDeadline(firstExit.promise)).toEqual({ name: testCase.expected.cancelled, cancelled: true });
      expect(targetSends.mock.calls.map(([message]) => message)).toContainEqual(expect.objectContaining({
        method: "notifications/cancelled",
        params: expect.objectContaining({ requestId: targetId }),
      }));
      release.resolve();
      const result = await withinDeadline(peer);
      expect(result.isError).not.toBe(true);
      expect(result.structuredContent).toEqual(testCase.expected.peer_result);
      expect(exits).toHaveLength(2);
      expect(exits[1]).toEqual({ name: testCase.peer, cancelled: false });
    } finally {
      clearTimeout(deadline);
      release.resolve();
      await Promise.all([...new Set([targetClient, peerClient])].map((client) => client.close()));
      await closeTransport?.();
    }
  }, 10_000);
}
