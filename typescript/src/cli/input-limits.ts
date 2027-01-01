import { embeddedScope } from "./embedded-scope.js";
import { createReadStream } from "node:fs";
import { InvalidArgumentError } from "commander";
import { InvalidCliInputError } from "./errors.js";

const DEFAULT_INPUT_LIMIT = 10 * 1024 * 1024;
const LIMIT_MESSAGE = "Input size limit must be a positive integer of at most 9007199254740991 bytes.";

function parseLimit(raw: unknown): number | undefined {
  const limit: unknown = typeof raw === "string" && /^[0-9]{1,16}$/.test(raw) ? Number(raw) : raw;
  return typeof limit === "number" && Number.isSafeInteger(limit) && limit > 0 ? limit : undefined;
}

export function parseMaxInputBytes(value: string): string {
  if (parseLimit(value) === undefined) throw new InvalidArgumentError(LIMIT_MESSAGE);
  return value;
}

export async function resolveInputLimit(
  largeInput: boolean | undefined,
  maxInputBytes?: string,
  hostConfig = true,
): Promise<number | undefined> {
  if (largeInput) return undefined;
  let raw: unknown = maxInputBytes;
  if (raw === undefined && hostConfig) {
    const { ConfigResolver } = await import("./config.js");
    raw = new ConfigResolver().resolve("apcore-cli.stdin_buffer_limit", undefined, "APCORE_CLI_STDIN_BUFFER_LIMIT");
  }
  if (raw === undefined || raw === null) return DEFAULT_INPUT_LIMIT;
  const limit = parseLimit(raw);
  if (limit === undefined) throw new InvalidCliInputError(LIMIT_MESSAGE);
  return limit;
}

export async function readInputText(source: string, label: string, limit: number | undefined): Promise<string> {
  const fromStdin = source === "-";
  const injected = fromStdin ? embeddedScope.getStore()?.stdin : undefined;
  if (injected !== undefined) {
    if (limit !== undefined && Buffer.byteLength(injected) > limit) {
      throw new InvalidCliInputError(`${label} input exceeds the ${limit} byte limit.`);
    }
    return injected;
  }
  const chunks: Buffer[] = [];
  let size = 0;
  try {
    const stream = fromStdin ? process.stdin : createReadStream(source, { end: limit });
    for await (const chunk of stream.iterator({ destroyOnReturn: !fromStdin })) {
      const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk), "utf8");
      size += buffer.byteLength;
      if (limit !== undefined && size > limit) {
        const maximum = limit === DEFAULT_INPUT_LIMIT ? "10 MiB" : `${limit} byte`;
        throw new InvalidCliInputError(`${label} input exceeds the ${maximum} limit. Use --large-input to override.`);
      }
      chunks.push(buffer);
    }
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(Buffer.concat(chunks, size));
  } catch (error) {
    if (error instanceof InvalidCliInputError) throw error;
    const input = fromStdin ? label : `input ${label}`;
    throw new InvalidCliInputError(`Could not read ${input}: ${error instanceof Error ? error.message : String(error)}.`);
  }
}
