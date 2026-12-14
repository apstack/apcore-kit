import http from "node:http";
import { BoundEntry, Executor, type AuditSink, type Authorizer, type Registry as CoreRegistry } from "apcore-js";
import type { Express } from "express";
import { Config } from "../config/index.js";
import { A2AServerFactory } from "./server/factory.js";
import type { Registry } from "./adapters/agent-card.js";
import type { Authenticator } from "./auth/types.js";
import type { PushNotificationStore, TaskStore } from "@a2a-js/sdk/server";
import type { ArtifactLinkPolicy } from "./artifact-links.js";

const A2A_NAMESPACE = "apcore-a2a";
const DEFAULT_EXECUTION_TIMEOUT = 300; // seconds (matches the registered namespace default)

/**
 * Resolve the task execution timeout (seconds).
 *
 * Precedence: explicit option > apcore Config (`apcore-a2a.execution_timeout`,
 * incl. `APCORE_A2A_EXECUTION_TIMEOUT` env override in namespace mode) > bare
 * `APCORE_A2A_EXECUTION_TIMEOUT` env var (honored even without a config file) >
 * the registered namespace default. Mirrors the Python binding.
 */
function resolveExecutionTimeout(explicit?: number): number {
  if (explicit !== undefined) return explicit;
  const fromConfig = Config.load(undefined, { validate: false }).get(
    `${A2A_NAMESPACE}.execution_timeout`,
  );
  if (fromConfig !== undefined && fromConfig !== null) return Number(fromConfig);
  const env = process.env.APCORE_A2A_EXECUTION_TIMEOUT;
  if (env !== undefined) return parseInt(env, 10);
  return DEFAULT_EXECUTION_TIMEOUT;
}

function assertMethods<T extends object>(name: string, value: T | undefined, methods: readonly (keyof T & string)[]): void {
  if (!value) return;
  const missing = methods.filter(method => typeof value[method] !== "function");
  if (missing.length > 0) throw new TypeError(`${name} missing required methods: ${missing.join(", ")}`);
}

export interface AsyncServeOptions {
  name?: string;
  description?: string;
  version?: string;
  url?: string;
  auth?: Authenticator;
  /** Explicit Core providers when assembling the server from a registry. */
  governance?: { authorizer: Authorizer; auditSink: AuditSink };
  /** Resolve hosted references in authenticated, finalized unary results. */
  artifactLinks?: ArtifactLinkPolicy;
  taskStore?: TaskStore;
  /** Optional durable push configuration store, scoped by the SDK call context. */
  pushNotificationStore?: PushNotificationStore;
  /** Reject declared input media types absent from the Agent Card's default input modes. */
  validateInputModes?: boolean;
  corsOrigins?: string[];
  pushNotifications?: boolean;
  explorer?: boolean;
  explorerPrefix?: string;
  executionTimeout?: number;
  metrics?: boolean;
  sysModules?: boolean;
  /**
   * Forward apcore's own reason for a governance refusal (ACL denial, approval
   * denial, approval timeout) instead of the fixed per-class string
   * (srs FR-ERR-011). Off by default.
   *
   * The *class* of refusal is conveyed either way — each has its own JSON-RPC
   * code and a `rejected` task state; this decides only whether the *detail*
   * travels with it. A server whose callers are its own agents wants it on: that
   * is what the apcore MCP binding reports today. A server facing untrusted
   * callers keeps the default.
   */
  discloseRefusalReason?: boolean;
}

export interface ServeOptions extends AsyncServeOptions {
  host?: string;
  port?: number;
  logLevel?: string;
  shutdownTimeout?: number;
}

interface RegistryWithConfig extends Registry {
  config?: Record<string, unknown>;
}

interface ExecutorLike {
  callAsync(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: unknown,
  ): Promise<Record<string, unknown>>;
  registry?: RegistryWithConfig;
}

export function resolveRegistryAndExecutor(
  obj: unknown,
): { registry: RegistryWithConfig; executor: ExecutorLike } {
  const o = obj as Record<string, unknown>;

  // Check executor first (more specific — callAsync is distinctive)
  if (typeof o.callAsync === "function") {
    const executor = o as unknown as ExecutorLike;
    const registry = executor.registry;
    if (!registry) {
      throw new TypeError(
        "Expected apcore Registry or Executor: executor has no .registry property",
      );
    }
    return { registry, executor };
  }

  if (typeof o.list === "function" && typeof o.getDefinition === "function") {
    const registry = o as unknown as RegistryWithConfig;
    const nestedExecutor = (o as Record<string, unknown>).executor as ExecutorLike | undefined;
    if (typeof nestedExecutor?.callAsync === "function") {
      return { registry, executor: nestedExecutor };
    }
    // Registry only — return as-is; asyncServe will create the Executor
    return { registry, executor: registry as unknown as ExecutorLike };
  }

  throw new TypeError("Expected apcore Registry or Executor");
}

/**
 * If the resolved executor doesn't have callAsync, attempt to create
 * an apcore Executor from the registry automatically.
 */
async function ensureExecutor(
  resolved: { registry: RegistryWithConfig; executor: ExecutorLike },
  governance: AsyncServeOptions["governance"],
  local: boolean,
): Promise<{ registry: RegistryWithConfig; executor: ExecutorLike }> {
  if (typeof resolved.executor.callAsync === "function") {
    if (governance !== undefined) throw new TypeError("Configure governance on the supplied A2A executor");
    return resolved;
  }
  const executor = new Executor({
    registry: resolved.registry as unknown as CoreRegistry,
    authorizer: governance?.authorizer ?? null,
    auditSink: governance?.auditSink ?? null,
    localZeroConfig: local && !governance?.authorizer,
    auditDisabled: local && !governance?.auditSink,
  });
  return { registry: resolved.registry, executor: executor as unknown as ExecutorLike };
}

export async function asyncServe(
  registryOrExecutor: unknown,
  opts: AsyncServeOptions = {},
): Promise<Express> {
  return buildApp(registryOrExecutor, opts, false, false);
}

async function buildApp(
  registryOrExecutor: unknown,
  opts: AsyncServeOptions,
  local: boolean,
  network: boolean,
): Promise<Express> {
  let effectiveInput = registryOrExecutor;
  if (registryOrExecutor instanceof BoundEntry) {
    if (registryOrExecutor.isClosed) {
      throw new TypeError(`BoundEntry '${registryOrExecutor.scope.entryId}' is closed`);
    }
    if (!registryOrExecutor.scope.remote) {
      throw new TypeError("A2A serving does not permit a local BoundEntry");
    }
    effectiveInput = registryOrExecutor.executor;
  }
  const { registry, executor } = await ensureExecutor(
    resolveRegistryAndExecutor(effectiveInput),
    opts.governance,
    local,
  );
  if (executor instanceof Executor && !executor.remoteGovernanceReady) {
    throw new TypeError(
      "A2A serving requires a remote-governance-ready Executor or BoundEntry (non-permissive Authorizer and real AuditSink with audit enabled)",
    );
  }
  if (network && (!opts.auth || !(executor instanceof Executor) || !executor.remoteGovernanceReady)) {
    const isPublicBound = registryOrExecutor instanceof BoundEntry && registryOrExecutor.scope.mode === "public";
    if (!isPublicBound) {
      throw new TypeError("Remote A2A requires authenticated requests and a Core executor with a non-permissive authorizer");
    }
  }

  // Validate registry has at least one module
  const modules = registry.list();
  if (modules.length === 0) {
    throw new ValueError(
      "Registry contains zero modules; at least one module is required to serve an A2A agent",
    );
  }

  // Resolve metadata with fallbacks
  const projectConfig =
    ((registry.config as Record<string, unknown>)?.project as Record<string, unknown>) ?? {};
  const resolvedName = opts.name ?? (projectConfig.name as string) ?? "Apcore Agent";
  const resolvedVersion = opts.version ?? (projectConfig.version as string) ?? "0.0.0";
  const resolvedDescription =
    opts.description ??
    (projectConfig.description as string) ??
    `apcore agent with ${modules.length} skills`;

  assertMethods("auth", opts.auth, ["authenticate", "securitySchemes"]);
  assertMethods("taskStore", opts.taskStore, ["save", "load"]);
  assertMethods("pushNotificationStore", opts.pushNotificationStore, ["save", "load", "delete"]);

  const factory = new A2AServerFactory();
  const { app } = await factory.create(registry, executor, {
    name: resolvedName,
    description: resolvedDescription,
    version: resolvedVersion,
    url: opts.url ?? "http://localhost:8000",
    taskStore: opts.taskStore,
    pushNotificationStore: opts.pushNotificationStore,
    validateInputModes: opts.validateInputModes,
    auth: opts.auth,
    artifactLinks: opts.artifactLinks,
    corsOrigins: opts.corsOrigins,
    pushNotifications: opts.pushNotifications,
    explorer: opts.explorer,
    explorerPrefix: opts.explorerPrefix,
    executionTimeout: resolveExecutionTimeout(opts.executionTimeout),
    metrics: opts.metrics,
    sysModules: opts.sysModules,
    discloseRefusalReason: opts.discloseRefusalReason,
  });

  return app;
}

export function serve(
  registryOrExecutor: unknown,
  opts: ServeOptions = {},
): void {
  const host = opts.host ?? "127.0.0.1";
  const port = opts.port ?? 8000;
  const resolvedUrl = opts.url ?? `http://${host}:${port}`;
  const local = host === "127.0.0.1" || host === "::1" || host === "localhost";

  buildApp(registryOrExecutor, { ...opts, url: resolvedUrl }, local && !opts.auth, !local)
    .then((app) => {
      const server = http.createServer(app);

      // Track open connections so we can destroy them on shutdown
      const connections = new Set<import("net").Socket>();
      server.on("connection", (conn) => {
        connections.add(conn);
        conn.on("close", () => connections.delete(conn));
      });

      let shuttingDown = false;
      const shutdown = () => {
        if (shuttingDown) return;
        shuttingDown = true;

        // Destroy idle keep-alive connections so server.close() can finish
        for (const conn of connections) {
          conn.destroy();
        }
        server.close(() => process.exit(0));
        setTimeout(() => process.exit(1), (opts.shutdownTimeout ?? 30) * 1000);
      };

      process.on("SIGTERM", shutdown);
      process.on("SIGINT", shutdown);

      server.listen(port, host, () => {
        console.log(`A2A agent listening on ${resolvedUrl}`);
      });
    })
    .catch((e) => {
      console.error(`Failed to start A2A agent: ${e}`);
      process.exit(1);
    });
}

class ValueError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ValueError";
  }
}
