/**
 * Task-addressed methods are scoped to the authenticated principal (callpact #34).
 *
 * a2a-js scopes task storage by an owner resolved from the ServerCallContext
 * (`resolveUserScope` -> `context.user?.userName`), and DefaultRequestHandler
 * loads the task from that context-scoped store before every task-addressed
 * method. The handlers were mounted with `UserBuilder.noAuthentication`, so
 * every request carried an UnauthenticatedUser and every caller shared one
 * owner bucket: `ListTasks` returned every caller's tasks including their full
 * stdout, and any principal holding another's task id could read it, cancel it,
 * or redirect its terminal statusUpdate to a webhook of its choosing.
 */
import { describe, it, expect, vi, afterAll } from "vitest";
import request from "supertest";
import type { Express } from "express";
import type { Server } from "node:http";
import { TaskState } from "@a2a-js/sdk";
import { InMemoryTaskStore, type TaskStore } from "@a2a-js/sdk/server";
import { Executor, InMemoryAuditSink, Registry as CoreRegistry, createIdentity } from "apcore-js";
import { ACL, ACLAuthorizer, type ACLRule } from "apcore-kit/config";
import jwt from "jsonwebtoken";
import { anonymousContext } from "../../../src/a2a/server/context.js";
import { A2AServerFactory, createLocalA2AServer } from "../../../src/a2a/server/factory.js";
import { JWTAuthenticator } from "../../../src/a2a/auth/jwt.js";
import type { Registry } from "../../../src/a2a/adapters/agent-card.js";
import type { Authenticator } from "../../../src/a2a/auth/types.js";

const ALICE = "alice";
const BOB = "bob";
const UNKNOWN_TASK_ID = "00000000-0000-0000-0000-000000000000";

/** The A2A TaskNotFound code must mask both nonexistent and unauthorized tasks. */
const TASK_NOT_FOUND_CODE = -32001;

function makeRegistry(): Registry {
  const modules: Record<string, unknown> = {
    echo: { module_id: "echo", description: "Echo a payload back", input_schema: { type: "object" } },
  };
  return {
    list: () => Object.keys(modules),
    getDefinition: (id: string) => (modules[id] as never) ?? null,
  };
}

function makeGovernedExecutor(registry: CoreRegistry, rules: readonly ACLRule[]): Executor {
  return new Executor({
    registry,
    governed: true,
    authorizer: new ACLAuthorizer(new ACL(rules)),
    auditSink: new InMemoryAuditSink(),
  });
}

/** Authenticator whose bearer token *is* the principal id. */
const bearerIsPrincipal: Authenticator = {
  authenticate: (headers) => {
    const token = (headers["authorization"] ?? "").replace(/^Bearer\s+/i, "").trim();
    return token ? createIdentity(token) : null;
  },
  securitySchemes: () => ({ bearerAuth: { type: "http", scheme: "bearer" } }),
};

async function makeApp(auth?: Authenticator, taskStore?: TaskStore): Promise<Express> {
  const { app } = await createLocalA2AServer(new A2AServerFactory(),
    makeRegistry(),
    { callAsync: vi.fn().mockResolvedValue({ result: "ok" }) },
    {
      name: "Scoping Agent",
      description: "d",
      version: "1",
      url: "http://localhost",
      auth,
      taskStore,
      pushNotifications: true,
    },
  );
  return app;
}

/**
 * One listening server per app, reused by every request.
 *
 * `request(app)` starts — and tears down — a throwaway server per call. Doing
 * that dozens of times in quick succession made roughly 1 request in 120 miss
 * the app's middleware chain entirely and come back `404 Cannot POST /`, which
 * surfaced as an intermittent failure of the cross-principal assertions below:
 * an attacker request that should have been refused instead produced an empty
 * body, so `error?.code` read as `undefined`. Measured: ~1/120 failures when
 * each request built its own server, 0 in 600 when the server was reused.
 * Nothing in the server code was involved — the requests never reached it.
 */
const servers = new WeakMap<Express, Promise<Server>>();
const openServers: Server[] = [];

function serverFor(app: Express): Promise<Server> {
  let pending = servers.get(app);
  if (!pending) {
    // Awaiting `listening` matters: `listen()` binds asynchronously, and
    // handing supertest a socket that is not up yet reintroduces the very race
    // this helper exists to remove.
    pending = new Promise<Server>((resolve, reject) => {
      const server = app.listen(0);
      openServers.push(server);
      server.once("listening", () => resolve(server));
      server.once("error", reject);
    });
    servers.set(app, pending);
  }
  return pending;
}

afterAll(() => {
  for (const server of openServers) server.close();
});

type RpcResponse = { result?: Record<string, unknown>; error?: { code: number; message: string } };

async function rpc(
  app: Express,
  who: string,
  method: string,
  params: unknown,
): Promise<RpcResponse> {
  const res = await request(await serverFor(app))
    .post("/")
    .set("Authorization", `Bearer ${who}`)
    // a2a-js treats a request with no A2A-Version header as v0.3 (spec section
    // 3.6.2) and this server speaks 1.0 only, so the header is mandatory here.
    .set("A2A-Version", "1.0")
    .send({ jsonrpc: "2.0", id: "1", method, params });
  return res.body as RpcResponse;
}

/** Run one task as `who` and return its id. */
async function submit(app: Express, who: string, messageId: string, skillId = "echo"): Promise<string> {
  const body = await rpc(app, who, "SendMessage", {
    message: {
      messageId,
      role: "ROLE_USER",
      parts: [{ text: "{}" }],
      metadata: { skillId },
    },
  });
  expect(body.error, JSON.stringify(body)).toBeUndefined();
  return (body.result as { task: { id: string } }).task.id;
}

async function listTaskIds(app: Express, who: string): Promise<string[]> {
  const body = await rpc(app, who, "ListTasks", {});
  expect(body.error, JSON.stringify(body)).toBeUndefined();
  const tasks = (body.result as { tasks?: { id: string }[] }).tasks ?? [];
  return tasks.map((t) => t.id).sort();
}

describe("verified delegated A2A task authority", () => {
  const key = "a2a-signed-test-secret";
  const issuer = "https://issuer.example";
  const audience = "a2a-test";
  const skillId = "secure.echo";
  const auth = new JWTAuthenticator(key, {
    issuer, audience, delegatedClaims: { scpClaim: "scp", actorRolesClaim: "currentRoles" },
  });

  function signed(claims: Record<string, unknown> = {}, secret = key): string {
    return jwt.sign({
      iss: issuer, aud: audience, sub: "subject", exp: Math.floor(Date.now() / 1000) + 300,
      scp: ["read", "write"], roles: ["subject-role"],
      act: { sub: "same-actor", currentRoles: ["runner"], act: { sub: "prior", currentRoles: ["admin"] } },
      ...claims,
    }, secret);
  }

  it("validates the signed issuer, audience and time window before selecting a current actor", async () => {
    const current = auth.authenticate({ authorization: `Bearer ${signed()}` });
    expect(current?.roles).toEqual(["runner"]);
    expect(current?.rootSubject.roles).toEqual(["subject-role"]);
    expect(current?.delegationDepth).toBe(1);
    expect(current?.scopes).toEqual(["read", "write"]);
    for (const token of [signed({}, "different-key"), signed({ iss: "wrong" }), signed({ aud: "wrong" }),
      signed({ iat: Math.floor(Date.now() / 1000) + 150 }), signed({ scope: "yes", scp: ["no"] })]) {
      expect(auth.authenticate({ authorization: `Bearer ${token}` })).toBeNull();
    }
  });

  it("hides old task results, lists, and push subscriptions after scope or subject changes", async () => {
    const registry = new CoreRegistry();
    await registry.register(skillId, {
      description: "Echo a scoped result",
      inputSchema: { type: "object" }, outputSchema: { type: "object" },
      execute: () => ({ value: "private" }),
    });
    const executor = makeGovernedExecutor(registry, [{
      callers: ["@external"], targets: [skillId], effect: "allow",
      conditions: { scopes: ["write"], roles: ["runner"], subject_roles: ["subject-role"] },
    }]);
    const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as never, executor, {
      name: "Scoped Agent", description: "d", version: "1", url: "http://localhost",
      auth, pushNotifications: true,
    });
    const broad = signed();
    const result = await rpc(app, broad, "SendMessage", {
      message: { messageId: "m-scoped", role: "ROLE_USER", parts: [{ text: "{}" }], metadata: { skillId } },
    });
    expect(result.error, JSON.stringify(result)).toBeUndefined();
    const task = (result.result as { task: { id: string } }).task.id;
    expect((await rpc(app, signed(), "GetTask", { id: task })).result?.id).toBe(task);
    expect(await listTaskIds(app, signed())).toEqual([task]);
    for (const current of [signed({ scp: ["read"] }), signed({ sub: "other-subject" })]) {
      expect((await rpc(app, current, "GetTask", { id: task })).error?.code).toBe(TASK_NOT_FOUND_CODE);
      expect((await rpc(app, current, "ListTaskPushNotificationConfigs", { taskId: task })).error?.code).toBe(TASK_NOT_FOUND_CODE);
      expect(await listTaskIds(app, current)).toEqual([]);
    }
    const invalid = await request(await serverFor(app)).post("/")
      .set("Authorization", `Bearer ${signed({}, "different-key")}`).set("A2A-Version", "1.0")
      .send({ jsonrpc: "2.0", id: "bad-token", method: "GetTask", params: { id: task } });
    expect(invalid.status).toBe(401);
  });

  it("pages through hidden tasks without exposing storage cursors or counts", async () => {
    class SingleRowStore extends InMemoryTaskStore {
      override list(...[params, context]: Parameters<InMemoryTaskStore["list"]>) {
        return super.list({ ...params, pageSize: 1 }, context);
      }
    }
    const registry = new CoreRegistry();
    const readSkill = "secure.read";
    for (const id of [skillId, readSkill]) {
      await registry.register(id, {
        description: "Return a scoped result",
        inputSchema: { type: "object" }, outputSchema: { type: "object" },
        execute: () => ({ value: "private" }),
      });
    }
    const executor = makeGovernedExecutor(registry, [
      { callers: ["@external"], targets: [skillId], effect: "allow", conditions: { scopes: ["write"] } },
      { callers: ["@external"], targets: [readSkill], effect: "allow", conditions: { scopes: ["read"] } },
    ]);
    const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as never, executor, {
      name: "Scoped Agent", description: "d", version: "1", url: "http://localhost",
      auth, taskStore: new SingleRowStore(),
    });
    const broad = signed();
    const oldest = await submit(app, broad, "m-old-visible", readSkill);
    const recent = await submit(app, broad, "m-new-visible", readSkill);
    const hidden = await submit(app, broad, "m-hidden", skillId);
    const narrow = signed({ scp: ["read"] });
    const query = { status: "TASK_STATE_COMPLETED", pageSize: 1 };
    const page = await rpc(app, narrow, "ListTasks", query);
    const first = page.result as { tasks: { id: string }[]; totalSize: number; nextPageToken: string };
    expect(page.error, JSON.stringify(page)).toBeUndefined();
    expect(first.tasks.map(task => task.id)).toEqual([recent]);
    expect(first.totalSize).toBe(2);
    const cursor = first.nextPageToken;
    expect(cursor).toBeTruthy();
    expect(cursor).not.toContain(hidden);
    for (const credential of [signed({ scp: ["write"] }), signed({ sub: "other", scp: ["read"] })]) {
      const replay = await rpc(app, credential, "ListTasks", { ...query, pageToken: cursor });
      expect(replay.error?.message).toBe("Invalid page token");
    }
    const replay = await rpc(app, narrow, "ListTasks", { ...query, contextId: hidden, pageToken: cursor });
    expect(replay.error?.message).toBe("Invalid page token");
    const next = await rpc(app, narrow, "ListTasks", { ...query, pageToken: cursor });
    const second = next.result as typeof first;
    expect(next.error, JSON.stringify(next)).toBeUndefined();
    expect(second.tasks.map(task => task.id)).toEqual([oldest]);
    expect(second.totalSize).toBe(2);
    expect(second.nextPageToken ?? "").toBe("");
  });
});

describe("task scoping", () => {
  describe("reads", () => {
    it("hides another principal's task behind the same response as an unknown id", async () => {
      const app = await makeApp(bearerIsPrincipal);
      const aliceTask = await submit(app, ALICE, "m-alice");

      const own = await rpc(app, ALICE, "GetTask", { id: aliceTask });
      expect((own.result as { id: string }).id).toBe(aliceTask);

      const denied = (await rpc(app, BOB, "GetTask", { id: aliceTask })).error;
      const unknown = (await rpc(app, BOB, "GetTask", { id: UNKNOWN_TASK_ID })).error;
      // Masked as "not found", not "forbidden" (srs FR-ERR-003): a caller must
      // not learn that another principal's task id exists. Both responses are a
      // pure function of the id the caller itself supplied, so task ids cannot
      // be probed.
      expect(denied?.code).toBe(TASK_NOT_FOUND_CODE);
      expect(unknown?.code).toBe(TASK_NOT_FOUND_CODE);
      expect(denied?.message).toBe(`Task not found: ${aliceTask}`);
      expect(unknown?.message).toBe(`Task not found: ${UNKNOWN_TASK_ID}`);
    });

    it("lists only the caller's own tasks", async () => {
      const app = await makeApp(bearerIsPrincipal);
      const aliceOne = await submit(app, ALICE, "m-a1");
      const aliceTwo = await submit(app, ALICE, "m-a2");
      const bobTask = await submit(app, BOB, "m-b1");

      const aliceIds = await listTaskIds(app, ALICE);
      const bobIds = await listTaskIds(app, BOB);

      expect(aliceIds).toEqual([aliceOne, aliceTwo].sort());
      expect(bobIds).toEqual([bobTask]);
      // The defect this closes: bob could read the full stdout of alice's tasks.
      expect(aliceIds).not.toContain(bobTask);
    });

    it("scopes cancel to the owner", async () => {
      const app = await makeApp(bearerIsPrincipal);
      const aliceTask = await submit(app, ALICE, "m-alice");

      const denied = (await rpc(app, BOB, "CancelTask", { id: aliceTask })).error;
      expect(denied?.code).toBe(TASK_NOT_FOUND_CODE);
      expect(denied?.message).toBe(`Task not found: ${aliceTask}`);
    });
  });

  describe("push notification configs", () => {
    it("scopes set to the owner", async () => {
      // The worst of the six: a redirect of somebody else's terminal statusUpdate.
      const app = await makeApp(bearerIsPrincipal);
      const aliceTask = await submit(app, ALICE, "m-alice");

      const owner = await rpc(app, ALICE, "CreateTaskPushNotificationConfig", {
        taskId: aliceTask,
        url: "https://alice.example/hook",
      });
      expect(owner.error, JSON.stringify(owner)).toBeUndefined();
      expect(owner.result?.url).toBe("https://alice.example/hook");

      const attacker = await rpc(app, BOB, "CreateTaskPushNotificationConfig", {
        taskId: aliceTask,
        url: "https://attacker.example/hook",
      });
      expect(attacker.error?.code).toBe(TASK_NOT_FOUND_CODE);
    });

    it("scopes get and delete to the owner", async () => {
      const app = await makeApp(bearerIsPrincipal);
      const aliceTask = await submit(app, ALICE, "m-alice");
      const created = await rpc(app, ALICE, "CreateTaskPushNotificationConfig", {
        taskId: aliceTask,
        url: "https://alice.example/hook",
      });
      expect(created.error, JSON.stringify(created)).toBeUndefined();
      const configId = (created.result as { id: string }).id;
      const params = { taskId: aliceTask, id: configId };

      expect((await rpc(app, ALICE, "GetTaskPushNotificationConfig", params)).error).toBeUndefined();
      expect((await rpc(app, BOB, "GetTaskPushNotificationConfig", params)).error?.code).toBe(
        TASK_NOT_FOUND_CODE,
      );
      // Deleting the owner's config would silently suppress their notifications.
      expect((await rpc(app, BOB, "DeleteTaskPushNotificationConfig", params)).error?.code).toBe(
        TASK_NOT_FOUND_CODE,
      );
      // The owner's config survived the attempt.
      expect((await rpc(app, ALICE, "GetTaskPushNotificationConfig", params)).error).toBeUndefined();
    });

    it("scopes list to the owner", async () => {
      const app = await makeApp(bearerIsPrincipal);
      const aliceTask = await submit(app, ALICE, "m-alice");

      expect(
        (await rpc(app, BOB, "ListTaskPushNotificationConfigs", { taskId: aliceTask })).error?.code,
      ).toBe(TASK_NOT_FOUND_CODE);
    });
  });

  describe("degradation without an authenticator", () => {
    it("puts every caller in one owner bucket", async () => {
      // Documented degradation, matching a2a-js's own UnauthenticatedUser:
      // resolveUserScope falls back to a single bucket when userName is empty.
      // A single-tenant deployment is therefore unaffected by this change, and
      // configuring auth is what turns scoping on.
      const app = await makeApp();
      const taskId = await submit(app, "", "m-anon-1");

      const other = await rpc(app, "someone-else", "GetTask", { id: taskId });
      expect((other.result as { id: string }).id).toBe(taskId);
    });
  });
});



it("paginates unfiltered and filtered results using live JSON-RPC with caller isolation", async () => {
  const app = await makeApp(bearerIsPrincipal);
  const card = await request(await serverFor(app)).get("/.well-known/agent-card.json");
  expect(card.body.capabilities).toMatchObject({ streaming: true, pushNotifications: true, extendedAgentCard: true });
  const extended = await rpc(app, ALICE, "GetExtendedAgentCard", {});
  expect(extended.result?.name).toBe(card.body.name);
  const firstAlice = await submit(app, ALICE, "page-alice-first");
  const secondAlice = await submit(app, ALICE, "page-alice-second");
  const bobTask = await submit(app, BOB, "page-bob");

  type Page = { tasks: { id: string; contextId: string }[]; totalSize: number; pageSize: number; nextPageToken: string };
  for (const filter of [{}, { status: "TASK_STATE_COMPLETED" }]) {
    const params = { pageSize: 1, ...filter };
    const first = await rpc(app, ALICE, "ListTasks", params);
    expect(first.error).toBeUndefined();
    const page = first.result as Page;
    expect(page.totalSize).toBe(2);
    expect(page.pageSize).toBe(1);
    expect(page.tasks).toHaveLength(1);
    expect(page.nextPageToken).toBeTruthy();

    const next = await rpc(app, ALICE, "ListTasks", { ...params, pageToken: page.nextPageToken });
    const final = next.result as Page;
    expect(final.totalSize).toBe(2);
    expect(final.nextPageToken).toBe("");
    expect([...page.tasks, ...final.tasks].map(t => t.id).sort()).toEqual([firstAlice, secondAlice].sort());
    expect(page.tasks[0].id).not.toBe(bobTask);

    const byContext = await rpc(app, ALICE, "ListTasks", { contextId: page.tasks[0].contextId, ...filter });
    expect(byContext.result).toMatchObject({ pageSize: 50, totalSize: 1, nextPageToken: "" });
    expect((byContext.result as Page).tasks.map(t => t.id)).toEqual([page.tasks[0].id]);
  }
});

it.each(["anonymous", "scoped"])("includes the exact status timestamp boundary in %s listings", async (mode) => {
  const registry = new CoreRegistry();
  await registry.register("echo", {
    description: "Echo a result",
    inputSchema: { type: "object" }, outputSchema: { type: "object" },
    execute: () => ({ result: "ok" }),
  });
  const executor = makeGovernedExecutor(registry, [{
    callers: ["@external"], targets: ["echo"], effect: "allow",
    conditions: mode === "scoped" ? { scopes: ["read"] } : undefined,
  }]);
  const auth: Authenticator | undefined = mode === "scoped" ? {
    ...bearerIsPrincipal,
    authenticate: () => createIdentity(ALICE, "user", [], {}, { scopes: ["read"] }),
  } : undefined;
  const { app } = await createLocalA2AServer(new A2AServerFactory(), registry as never, executor, {
    name: "Timestamp Agent", description: "d", version: "1", url: "http://localhost", auth,
  });

  let equal: string;
  let newer: string;
  vi.useFakeTimers({ toFake: ["Date"] });
  try {
    vi.setSystemTime(new Date("2026-02-01T01:59:59.999Z"));
    await submit(app, ALICE, "older");
    vi.setSystemTime(new Date("2026-02-01T02:00:00.000Z"));
    equal = await submit(app, ALICE, "equal");
    vi.setSystemTime(new Date("2026-02-01T02:00:00.001Z"));
    newer = await submit(app, ALICE, "newer");
  } finally {
    vi.useRealTimers();
  }

  const filter = { pageSize: 1, statusTimestampAfter: "2026-02-01T03:00:00.000000000+01:00" };
  const first = await rpc(app, ALICE, "ListTasks", filter);
  expect(first.error).toBeUndefined();
  expect(first.result).toMatchObject({ tasks: [{ id: newer }], totalSize: 2, pageSize: 1 });
  expect(first.result?.nextPageToken).toBeTruthy();

  const second = await rpc(app, ALICE, "ListTasks", { ...filter, pageToken: first.result?.nextPageToken });
  expect(second.error).toBeUndefined();
  expect(second.result).toMatchObject({ tasks: [{ id: equal }], totalSize: 2, nextPageToken: "" });

  const fractional = await rpc(app, ALICE, "ListTasks", { statusTimestampAfter: "2026-02-01T02:00:00.000000001Z" });
  expect(fractional.error).toBeUndefined();
  expect(fractional.result).toMatchObject({ tasks: [{ id: newer }], totalSize: 1, nextPageToken: "" });
});

it("compares fractional timestamps in an explicitly provided SDK store", async () => {
  const store = new InMemoryTaskStore();
  const context = anonymousContext();
  const state = TaskState.TASK_STATE_COMPLETED;
  // A recent filter should not require loading past the store's scan page size.
  for (let index = 0; index < 100; index++) {
    await store.save({
      id: `old-${index}`, contextId: "fractional",
      status: { state, timestamp: "2026-02-01T01:59:59.999Z" },
    }, context);
  }
  for (const [id, fraction] of [["older", "001"], ["equal", "002"], ["newer", "003"]]) {
    await store.save({
      id, contextId: "fractional",
      status: { state, timestamp: `2026-02-01T02:00:00.000000${fraction}Z` },
    }, context);
  }
  const app = await makeApp(undefined, store);
  const filter = { statusTimestampAfter: "2026-02-01T03:00:00.000000002+01:00" };
  const list = vi.spyOn(InMemoryTaskStore.prototype, "list");
  try {
    const response = await rpc(app, ALICE, "ListTasks", filter);
    expect(response.error).toBeUndefined();
    expect(response.result).toMatchObject({ tasks: [{ id: "newer" }, { id: "equal" }], totalSize: 2, pageSize: 50 });
    expect(list).toHaveBeenCalledTimes(1);
  } finally {
    list.mockRestore();
  }

  const maxPage = await rpc(app, ALICE, "ListTasks", { ...filter, pageSize: 100 });
  expect(maxPage.result).toMatchObject({ totalSize: 2, pageSize: 100 });
  const oversizedPage = await rpc(app, ALICE, "ListTasks", { ...filter, pageSize: 101 });
  expect(oversizedPage.error?.message).toBe("pageSize must be between 1 and 100");
});

it("passes the original timestamp filter to a custom store", async () => {
  const backing = new InMemoryTaskStore();
  const list = vi.fn(backing.list.bind(backing));
  const app = await makeApp(undefined, {
    load: backing.load.bind(backing), save: backing.save.bind(backing), list,
  });
  const statusTimestampAfter = "2026-02-01T03:00:00.000000002+01:00";
  const response = await rpc(app, ALICE, "ListTasks", { statusTimestampAfter });
  expect(response.error).toBeUndefined();
  expect(list).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ statusTimestampAfter }), expect.anything());
});
