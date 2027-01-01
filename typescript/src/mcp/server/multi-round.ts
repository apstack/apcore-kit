import { createHash, randomBytes } from "node:crypto";
import { setTimeout } from "node:timers/promises";
import { inputRequired, type InputRequiredResult, type JSONObject } from "@modelcontextprotocol/server";
import { CreateMessageResultSchema, ElicitResultSchema, ErrorCode, ListRootsResultSchema, McpError } from "@modelcontextprotocol/sdk/types.js";
import type { AnyObjectSchema } from "@modelcontextprotocol/sdk/server/zod-compat.js";
import type { Identity } from "../auth/types.js";
import { canonicalJsonValue } from "../../internal/canonical-json.js";
import { validateMcpObject } from "./structured-output.js";

type Method = "tools/call" | "resources/read";
type InputRequests = NonNullable<InputRequiredResult["inputRequests"]>;
type InputRequest = InputRequests[string];
type ModuleTarget = readonly [moduleId: string, version: string | null];

export interface MultiRoundContext {
  readonly method: Method;
  readonly params: Readonly<Record<string, unknown>>;
  /** Zero on the initial preflight, then incremented with each retry. */
  readonly round: number;
  readonly state: JSONObject | undefined;
  /** The current round's validated response envelopes. Check answer content against application requirements. */
  readonly inputResponses: Readonly<Record<string, unknown>>;
  readonly identity: Identity | null;
  readonly signal: AbortSignal | undefined;
}

export type MultiRoundDecision =
  | { type: "input_required"; inputRequests?: InputRequests; state?: JSONObject }
  | { type: "complete"; arguments?: JSONObject };

/** Preflight only. The original operation enters the Core executor after completion. */
export type MultiRoundHandler = (context: MultiRoundContext) => MultiRoundDecision | Promise<MultiRoundDecision>;

export interface MultiRoundOptions {
  /** Exact served tool names. */
  tools?: Readonly<Record<string, MultiRoundHandler>>;
  /** Exact served resource URIs. */
  resources?: Readonly<Record<string, MultiRoundHandler>>;
  /** Lifetime of the entire exchange. Defaults to 5 minutes. */
  ttlMs?: number;
  /** Maximum number of continuation rounds. Defaults to 10. */
  maxRounds?: number;
  /** Maximum number of outstanding continuations per server. Defaults to 1024. */
  maxPending?: number;
}

export interface MultiRoundWireContext {
  requestState?: string;
  inputResponses?: Record<string, unknown>;
  droppedInputResponseKeys?: string[];
  signal?: AbortSignal;
  fulfillLegacyInput?: (request: InputRequest, timeoutMs: number) => Promise<unknown>;
}

const RESPONSE_SCHEMAS = {
  "elicitation/create": ElicitResultSchema,
  "sampling/createMessage": CreateMessageResultSchema,
  "roots/list": ListRootsResultSchema,
};

export function legacyInputResultSchema(request: InputRequest): AnyObjectSchema {
  return RESPONSE_SCHEMAS[request.method];
}

interface Checkpoint {
  binding: string;
  expiresAt: number;
  round: number;
  state?: JSONObject;
  inputRequests?: InputRequests;
}

function authority(identity: Identity | null): unknown {
  if (!identity) return null;
  return [identity.id, identity.type, identity.issuer ?? null, [...identity.roles].sort(), identity.attrs,
    identity.authorityKey?.() ?? null];
}

function checkpointError(): McpError {
  return new McpError(ErrorCode.InvalidParams, "Invalid or expired requestState", { reason: "invalid_request_state" });
}

export function rejectUnexpectedMultiRound(extra: MultiRoundWireContext): void {
  if (extra.requestState !== undefined || extra.inputResponses !== undefined || extra.droppedInputResponseKeys?.length) {
    throw checkpointError();
  }
}

function validatedResponses(checkpoint: Checkpoint, input: MultiRoundWireContext): Record<string, unknown> {
  const value = Object.create(null) as Record<string, unknown>;
  for (const [key, request] of Object.entries(checkpoint.inputRequests ?? {})) {
    if (input.droppedInputResponseKeys?.includes(key)) throw new McpError(ErrorCode.InvalidParams, "Invalid input response");
    if (!input.inputResponses || !Object.hasOwn(input.inputResponses, key)) continue;
    const parsed = RESPONSE_SCHEMAS[request.method].safeParse(input.inputResponses[key]);
    if (!parsed.success) throw new McpError(ErrorCode.InvalidParams, "Invalid input response");
    if (request.method === "elicitation/create" && request.params.mode !== "url") {
      const form = ElicitResultSchema.parse(parsed.data);
      if (form.action === "accept" && !validateMcpObject(request.params.requestedSchema, form.content ?? {})) {
        throw new McpError(ErrorCode.InvalidParams, "Input response does not match the requested form schema");
      }
    }
    value[key] = parsed.data;
  }
  return value;
}

function bindingFor(method: Method, params: Record<string, unknown>, identity: Identity | null, target: ModuleTarget | null): string {
  const { _meta, ...contents } = params;
  const { progressToken: _progress, traceparent: _traceparent, ...businessMeta } = (_meta ?? {}) as Record<string, unknown>;
  return createHash("sha256").update(JSON.stringify(canonicalJsonValue([
    method, contents, businessMeta, authority(identity), target,
  ]))).digest("hex");
}

function handlerMap(handlers?: Readonly<Record<string, MultiRoundHandler>>): Map<string, MultiRoundHandler> {
  const entries = Object.entries(handlers ?? {});
  if (entries.some(([name, callback]) => !name || typeof callback !== "function")) {
    throw new TypeError("Multi-round handlers require a non-empty operation key and callback");
  }
  return new Map(entries);
}

export class MultiRoundContinuations {
  private readonly tools: Map<string, MultiRoundHandler>;
  private readonly resources: Map<string, MultiRoundHandler>;
  private readonly pending = new Map<string, Checkpoint>();
  private readonly ttlMs: number;
  readonly maxRounds: number;
  private readonly maxPending: number;

  constructor(options: MultiRoundOptions) {
    this.tools = handlerMap(options.tools);
    this.resources = handlerMap(options.resources);
    this.ttlMs = options.ttlMs ?? 300_000;
    this.maxRounds = options.maxRounds ?? 10;
    this.maxPending = options.maxPending ?? 1024;
    if (![this.ttlMs, this.maxRounds, this.maxPending].every(value => Number.isSafeInteger(value) && value > 0)) {
      throw new RangeError("ttlMs, maxRounds and maxPending must be positive integers");
    }
  }

  has(method: Method, key: string): boolean {
    return this.handlers(method).has(key);
  }

  /** The SDK calls this before dispatch, including a legacy stdio shim retry. */
  verifyState(token: string): void {
    const checkpoint = this.pending.get(token);
    if (checkpoint && checkpoint.expiresAt > Date.now()) return;
    this.pending.delete(token);
    throw checkpointError();
  }

  async run(
    method: Method,
    key: string,
    params: Record<string, unknown>,
    identity: Identity | null,
    extra: MultiRoundWireContext,
    target: ModuleTarget | null = null,
  ): Promise<InputRequiredResult | { arguments?: JSONObject } | undefined> {
    const handler = this.handlers(method).get(key);
    if (!handler) {
      rejectUnexpectedMultiRound(extra);
      return;
    }
    const binding = bindingFor(method, params, identity, target);
    let checkpoint: Checkpoint = { binding, expiresAt: Date.now() + this.ttlMs, round: 0 };
    let responses: Record<string, unknown> = Object.create(null);
    if (extra.requestState !== undefined) {
      this.verifyState(extra.requestState);
      const stored = this.pending.get(extra.requestState);
      if (!stored || stored.binding !== binding) throw checkpointError();
      responses = validatedResponses(stored, extra);
      // No await between comparison and claiming the checkpoint. At most one
      // request can resume it, regardless of concurrent or repeated delivery.
      this.pending.delete(extra.requestState);
      checkpoint = stored;
    } else {
      rejectUnexpectedMultiRound(extra);
    }

    for (;;) {
      extra.signal?.throwIfAborted();
      if (checkpoint.expiresAt <= Date.now()) throw checkpointError();
      let result: MultiRoundDecision;
      try {
        result = await handler({ method, params: structuredClone(params), round: checkpoint.round, state: checkpoint.state,
          inputResponses: responses, identity, signal: extra.signal });
      } catch {
        throw new McpError(ErrorCode.InternalError, "Multi-round handler failed");
      }
      extra.signal?.throwIfAborted();
      if (checkpoint.expiresAt <= Date.now()) throw checkpointError();
      if (result?.type === "complete") {
        if (result.arguments !== undefined && (method !== "tools/call" || !isObject(result.arguments))) {
          throw new McpError(ErrorCode.InternalError, "Multi-round arguments must be a JSON object for tools/call");
        }
        return { arguments: result.arguments === undefined ? undefined : canonicalJsonValue(result.arguments) as JSONObject };
      }
      if (result?.type !== "input_required") throw new McpError(ErrorCode.InternalError, "Invalid multi-round result");
      if (checkpoint.round >= this.maxRounds) throw new McpError(ErrorCode.InvalidParams, "Multi-round limit exceeded");
      checkpoint = { binding, expiresAt: checkpoint.expiresAt, round: checkpoint.round + 1,
        state: result.state === undefined ? undefined : snapshotState(result.state),
        inputRequests: result.inputRequests === undefined ? undefined : structuredClone(result.inputRequests) };
      const fulfillInput = extra.fulfillLegacyInput;
      if (!fulfillInput) {
        const token = this.issue(checkpoint);
        return inputRequired({ requestState: token, inputRequests: checkpoint.inputRequests });
      }

      // Legacy HTTP uses the v1 SDK. Its per-call request API provides the
      // equivalent of the v2 SDK's built-in shim (used by legacy stdio).
      const inputs = Object.entries(checkpoint.inputRequests ?? {});
      if (inputs.length === 0) await setTimeout(100, undefined, { signal: extra.signal });
      const remainingMs = Math.max(1, checkpoint.expiresAt - Date.now());
      const answers = await Promise.all(inputs.map(async ([id, request]) =>
        [id, await fulfillInput(request, remainingMs)] as const));
      responses = validatedResponses(checkpoint, { inputResponses: Object.fromEntries(answers) });
    }
  }

  private handlers(method: Method): Map<string, MultiRoundHandler> {
    return method === "tools/call" ? this.tools : this.resources;
  }

  private issue(checkpoint: Checkpoint): string {
    const now = Date.now();
    for (const [key, value] of this.pending) {
      if (value.expiresAt <= now) this.pending.delete(key);
    }
    if (this.pending.size >= this.maxPending) throw new McpError(ErrorCode.InternalError, "Multi-round state capacity reached");
    const token = randomBytes(32).toString("base64url");
    this.pending.set(token, checkpoint);
    return token;
  }
}

function isObject(value: unknown): value is JSONObject {
  return value !== null && typeof value === "object" && !Array.isArray(value) &&
    [Object.prototype, null].includes(Object.getPrototypeOf(value));
}

function snapshotState(state: JSONObject): JSONObject {
  if (!isObject(state)) throw new McpError(ErrorCode.InternalError, "Multi-round state must be a JSON object");
  const normalized = canonicalJsonValue(state);
  if (Buffer.byteLength(JSON.stringify(normalized)) > 32_768) {
    throw new McpError(ErrorCode.InternalError, "Multi-round state is too large");
  }
  return normalized as JSONObject;
}
