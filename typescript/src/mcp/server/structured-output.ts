/** Protocol-aware structured results over the governed router's JSON text. */
import type { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { SSEServerTransport } from "@modelcontextprotocol/sdk/server/sse.js";
import type { Transport } from "@modelcontextprotocol/sdk/shared/transport.js";
import { InitializeRequestSchema, SUPPORTED_PROTOCOL_VERSIONS } from "@modelcontextprotocol/sdk/types.js";
import type { CallToolResult, Tool } from "@modelcontextprotocol/sdk/types.js";
import Ajv from "ajv";
import { compileOutputSchema, hasFiniteJsonNumbers, outputSchemaDialect } from "../../internal/output-schema.js";
import Ajv2020 from "ajv/dist/2020.js";
import Ajv2019 from "ajv/dist/2019.js";
import { cachedSchemaCompiler } from "../schema-cache.js";

const protocolVersions = new WeakMap<Server, string>();
const sessionProtocolServers = new WeakSet<Server>();

const observedServers = new WeakSet<Server>();
const observedTransports = new WeakMap<Server, Transport>();

function observeTransport(server: Server, transport: Transport): void {
  if (observedTransports.get(server) === transport) return;
  observedTransports.set(server, transport);
  const initializationIds = new Set<string | number>();
  const previousMessage = transport.onmessage;
  const previousSend = transport.send.bind(transport);
  protocolVersions.delete(server);
  if (transport instanceof SSEServerTransport) sessionProtocolServers.add(server);
  else sessionProtocolServers.delete(server);
  transport.onmessage = (message, extra) => {
    if ("id" in message && message.id !== undefined && InitializeRequestSchema.safeParse(message).success) {
      initializationIds.add(message.id);
    }
    previousMessage?.(message, extra);
  };
  transport.send = async (message, options) => {
    if ("result" in message && initializationIds.delete(message.id)) {
      const version = message.result.protocolVersion;
      if (typeof version === "string") protocolVersions.set(server, version);
    }
    await previousSend(message, options);
  };
}

/** Observe public SDK transports, including caller-supplied servers. */
export function observeStructuredProtocol(server: Server): void {
  if (observedServers.has(server) || typeof server.connect !== "function") return;
  observedServers.add(server);
  const connect = server.connect.bind(server);
  server.connect = async (transport: Transport): Promise<void> => {
    // Preserve the active observer when the SDK rejects another connection.
    if (server.transport) {
      await connect(transport);
      return;
    }
    observeTransport(server, transport);
    await connect(transport);
  };
  if (server.transport) observeTransport(server, server.transport);
}

/** HTTP headers are authoritative per request; params metadata is never trusted. */
export function supportsStructuredOutput(
  server: Server,
  extra?: { requestInfo?: { headers: Record<string, string | string[] | undefined> } },
): boolean {
  const version = extra?.requestInfo && !sessionProtocolServers.has(server)
    ? extra.requestInfo.headers["mcp-protocol-version"] ?? "2025-03-26"
    : protocolVersions.get(server) ?? "2025-03-26";
  return typeof version === "string" && SUPPORTED_PROTOCOL_VERSIONS.includes(version) && version >= "2025-06-18";
}

function invalidStructuredOutput(): CallToolResult {
  return {
    content: [{ type: "text", text: "Tool output does not match its advertised output schema." }],
    isError: true,
  };
}

const validators = { draft7: Ajv, draft2019: Ajv2019, draft2020: Ajv2020 };
const prepareValidator = cachedSchemaCompiler(schema =>
  compileOutputSchema(schema, validators[outputSchemaDialect(schema.$schema)]),
);

/** Validate an MCP object without applying defaults or coercions. */
export function validateMcpObject(schema: Record<string, unknown>, value: object): boolean {
  const validate = prepareValidator(schema);
  try {
    return validate(value) === true;
  } finally {
    // Ajv attaches the last call's diagnostics to the reusable function.
    validate.errors = null;
  }
}

function normalizeJsonNumber(token: string): string {
  const [mantissa, exponent = "0"] = token.toLowerCase().split("e");
  const negative = mantissa.startsWith("-");
  const unsigned = negative ? mantissa.slice(1) : mantissa;
  const point = unsigned.indexOf(".");
  const fractionLength = point < 0 ? 0 : unsigned.length - point - 1;
  const coefficient = unsigned.replace(".", "").replace(/^0+/, "");
  if (!coefficient) return "0";
  const significant = coefficient.replace(/0+$/, "");
  const power = BigInt(exponent) - BigInt(fractionLength) + BigInt(coefficient.length - significant.length);
  return `${negative ? "-" : ""}${significant}e${power}`;
}

/** Compare numeric values without reading digits inside quoted JSON strings. */
function hasLosslessJsonNumbers(text: string): boolean {
  const tokens = /"(?:[^"\\]|\\.)*"|-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  for (const match of text.matchAll(tokens)) {
    const token = match[0];
    if (token.startsWith('"')) continue;
    const encoded = JSON.stringify(Number(token));
    if (normalizeJsonNumber(token) !== normalizeJsonNumber(encoded)) return false;
  }
  return true;
}

/** Only already-redacted JSON objects can become structuredContent. */
export function addStructuredOutput(result: CallToolResult, tool?: Tool): CallToolResult {
  const { structuredContent: _previousStructuredContent, ...textResult } = result;
  if (result.isError) return textResult;
  const text = result.content[0]?.type === "text" ? result.content[0].text : undefined;
  let value: unknown;
  try {
    value = text === undefined ? undefined : JSON.parse(text);
    // A valid parse can still exceed the transport JSON encoder's nesting limit.
    JSON.stringify(value);
    if (text !== undefined && (!hasFiniteJsonNumbers(value) || !hasLosslessJsonNumbers(text))) {
      return tool?.outputSchema ? invalidStructuredOutput() : textResult;
    }
  } catch {
    return tool?.outputSchema ? invalidStructuredOutput() : textResult;
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return tool?.outputSchema ? invalidStructuredOutput() : textResult;
  }
  if (tool?.outputSchema) {
    try {
      if (!validateMcpObject(tool.outputSchema, value)) {
        return invalidStructuredOutput();
      }
    } catch {
      return invalidStructuredOutput();
    }
  }
  return { ...textResult, structuredContent: value as Record<string, unknown> };
}
