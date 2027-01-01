import { remoteTestEntry } from "../../fixtures/remote-entry.js";
import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { createIdentity, Executor, InMemoryAuditSink, readArtifact, Registry } from "apcore-js";
import { ACL, ACLAuthorizer } from "apcore-kit/config";
import { expect, it } from "vitest";
import { MCPArtifactStore, asyncServe } from "../../../src/mcp/index.js";
import { projectArtifactLinks } from "../../../src/mcp/artifacts.js";

it("supports Core reads while preserving resource URI reads", async () => {
  const owner = createIdentity("owner", "agent");
  const guest = createIdentity("guest", "agent");
  const store = new MCPArtifactStore();
  const content = new Uint8Array([1, 2, 3]);
  const id = store.put(content, { name: "preview.png", mimeType: "image/png", owner });
  const ref = { id, media_type: "image/png", size_bytes: content.length };

  expect(await readArtifact(store, ref, owner)).toEqual({ ref, content });
  expect(await store.read(id, owner, 2)).toBeNull();
  expect(await readArtifact(store, ref, guest)).toBeNull();
  expect(store.read("apcore-artifact://" + id, owner)).toEqual({ blob: "AQID", mimeType: "image/png" });
});

it("rechecks the artifact owner and current limits after warming the schema cache", () => {
  const owner = createIdentity("owner", "agent");
  const guest = createIdentity("guest", "agent");
  const store = new MCPArtifactStore();
  const id = store.put(new Uint8Array([1, 2]), { name: "preview.png", mimeType: "image/png", owner });
  const output = { preview: { id, media_type: "image/png", size_bytes: 2 } };
  const field = { type: "object", "x-mcp-artifact": true, "x-artifact-ref": true, "x-max-bytes": 2 };
  const schema = { type: "object", properties: { preview: field } };
  const declaration = { schema, isCurrent: () => true };
  expect(projectArtifactLinks(store, output, schema, owner, declaration)).toHaveLength(1);
  expect(projectArtifactLinks(store, output, schema, guest, declaration)).toEqual([]);
  field["x-max-bytes"] = 1;
  expect(projectArtifactLinks(store, output, schema, owner, declaration)).toEqual([]);
});

it("keeps valid links when validation of another declaration throws", () => {
  const owner = createIdentity("owner", "agent");
  const store = new MCPArtifactStore();
  const id = store.put(new Uint8Array([1]), { name: "preview.png", mimeType: "image/png", owner });
  const schema = {
    type: "object",
    properties: {
      broken: {
        type: "object", "x-mcp-artifact": true, "x-artifact-ref": true,
        get "x-max-bytes"(): never { throw new Error("unreadable fixture declaration"); },
      },
      preview: { type: "string", "x-mcp-artifact": true },
    },
  };
  expect(projectArtifactLinks(store, { broken: {}, preview: id }, schema, owner, { schema, isCurrent: () => true }))
    .toEqual([{ type: "resource_link", uri: "apcore-artifact://" + id, name: "preview.png", mimeType: "image/png", size: 1 }]);
});

it.each(["legacy", "canonical", "size-mismatch", "media-mismatch", "over-limit", "downgrade", "ambiguous", "stale", "duplicate"])(
  "only projects a valid guarded link over MCP (%s)", async (scenario) => {
    const owner = createIdentity("owner", "agent", ["renderer"], {}, { issuer: "fixture" });
    const guest = createIdentity("guest", "agent", ["renderer"], {}, { issuer: "fixture" });
    const store = new MCPArtifactStore({ maxBytes: 100 });
    const contents = Buffer.from(scenario === "over-limit" ? "long-data" : "preview");
    const key = store.put(contents, { name: "preview.png", mimeType: "image/png", owner });
    const media_type = scenario === "media-mismatch" ? "image/jpeg" : "image/png";
    const size_bytes = scenario === "size-mismatch" || scenario === "duplicate" ? 8 : 7;
    const reference = { id: key, media_type, size_bytes };
    const emitted = {
      artifact: scenario === "legacy" ? key : reference,
      ...(scenario === "duplicate" ? { duplicate: { ...reference, size_bytes: contents.length } } : {}),
    };
    const finalOutput = scenario === "downgrade" ? { artifact: key } : scenario === "over-limit"
      ? { artifact: { ...reference, size_bytes: contents.length } } : emitted;

    const moduleId = "media.preview";
    const registry = new Registry();
    const canonicalField = {
      ...(scenario === "downgrade" ? {} : { type: "object" }),
      "x-mcp-artifact": true, "x-artifact-ref": true, "x-media-types": [media_type], "x-max-bytes": 8,
    };
    const module = {
      description: "Return a preview",
      inputSchema: { type: "object", properties: {} },
      outputSchema: {
        type: "object",
        properties: {
          artifact: scenario === "legacy" ? { type: "string", "x-mcp-artifact": true } : canonicalField,
          ...(scenario === "duplicate" ? { duplicate: { ...canonicalField } } : {}),
        },
        required: ["artifact"],
        ...(scenario === "ambiguous" ? { allOf: [{}] } : {}),
      },
      execute: async () => {
        if (scenario === "stale") {
          await registry.unregister(moduleId);
          await registry.register(moduleId, module);
        }
        return finalOutput;
      },
    };
    await registry.register(moduleId, module);
    const acl = new ACL([{
      callers: ["@external"], targets: [moduleId], effect: "allow", description: "",
      conditions: { roles: ["renderer"] },
    }], "deny");
    const executor = remoteTestEntry(registry, { authorizer: new ACLAuthorizer(acl), auditSink: new InMemoryAuditSink() });
    const app = await asyncServe(executor as never, {
      async: false,
      artifactStore: store,
      authenticator: {
        async authenticate(headers) {
          if (headers.authorization === "Bearer owner") return owner;
          if (headers.authorization === "Bearer guest") return guest;
          return null;
        },
      },
    });
    const server = createServer(app.handler);
    const reader = new Client({ name: "artifact-fixture", version: "1" });
    let authorization = "Bearer owner";
    try {
      server.listen(0, "127.0.0.1");
      await once(server, "listening");
      const url = new URL(`http://127.0.0.1:${(server.address() as AddressInfo).port}/mcp`);
      await reader.connect(new StreamableHTTPClientTransport(url, {
        fetch: (input, init) => {
          const headers = new Headers(init?.headers);
          headers.set("Authorization", authorization);
          return fetch(input, { ...init, headers });
        },
      }));

      const uri = "apcore-artifact://" + key;
      const result = await reader.callTool({ name: moduleId, arguments: {} });
      const text = { type: "text", text: JSON.stringify(finalOutput) };
      const rejected = ["over-limit", "downgrade", "stale"].includes(scenario);
      const links = ["legacy", "canonical", "duplicate"].includes(scenario)
        ? [{ type: "resource_link", uri, name: "preview.png", mimeType: "image/png", size: 7 }] : [];
      if (rejected) {
        expect(result.isError).toBe(true);
        expect(result.structuredContent).toBeUndefined();
        expect(result.content.every(part => part.type !== "resource_link")).toBe(true);
      } else {
        expect(result.isError).not.toBe(true);
        expect(result.structuredContent).toEqual(finalOutput);
        expect(result.content).toEqual([text, ...links]);
      }
      expect((await reader.readResource({ uri })).contents).toEqual([
        { uri, blob: contents.toString("base64"), mimeType: "image/png" },
      ]);
      authorization = "Bearer guest";
      const guestResult = await reader.callTool({ name: moduleId, arguments: {} });
      if (rejected) {
        expect(guestResult.isError).toBe(true);
        expect(guestResult.content.every(part => part.type !== "resource_link")).toBe(true);
      } else {
        expect(guestResult.content).toEqual([text]);
      }
      await expect(reader.readResource({ uri })).rejects.toThrow(/artifact not found/i);
    } finally {
      await reader.close();
      await app.close();
      await new Promise<void>(resolve => server.close(() => resolve()));
    }
  });
