/**
 * C1 isolated startup probe verifying Core runtime exact-numbers/v1 enforcement.
 * Browser-safe (zero node:* imports).
 */

import { containsExactKeyword } from "./exact-schema.js";
import * as apcore from "apcore-js/core";

function probeSchema(maximum: string, version = 1): Record<string, unknown> {
  // Isolated schema with NO pattern, enum, or const so static checks cannot spoof support.
  return {
    type: "object",
    properties: {
      value: {
        type: "string",
        format: "decimal",
        "x-apcore-exact": {
          version,
          precision: 5,
          scale: 2,
          scaleMode: "fixed",
          maximum,
        },
      },
    },
    required: ["value"],
    additionalProperties: false,
  };
}

/**
 * Verify that the linked Core runtime truly enforces exact-numbers/v1.
 * Throws Error if Core lacks capability advertisement or fails any isolated probe.
 */
export function verifyExactNumbersRuntime(coreModule: Record<string, unknown> = apcore as unknown as Record<string, unknown>): void {
  const hasCap = coreModule["hasCapability"];
  if (typeof hasCap !== "function" || !hasCap("exact-numbers/v1")) {
    throw new Error("Core runtime does not advertise capability 'exact-numbers/v1'");
  }

  const jsonSchemaToTypeBox = coreModule["jsonSchemaToTypeBox"] as ((s: Record<string, unknown>) => unknown) | undefined;
  const SchemaValidatorCtor = coreModule["SchemaValidator"] as (new () => { validate(d: unknown, s: unknown): { valid: boolean } }) | undefined;
  if (typeof jsonSchemaToTypeBox !== "function" || typeof SchemaValidatorCtor !== "function") {
    throw new Error("Core runtime missing SchemaValidator / jsonSchemaToTypeBox");
  }

  const validator = new SchemaValidatorCtor();

  // Probe 1: maximum "9.99"
  const s1 = jsonSchemaToTypeBox(probeSchema("9.99"));
  if (!validator.validate({ value: "1.00" }, s1).valid) {
    throw new Error("Exact-numbers probe failed: rejected valid '1.00'");
  }
  if (!validator.validate({ value: "9.99" }, s1).valid) {
    throw new Error("Exact-numbers probe failed: rejected boundary '9.99'");
  }
  for (const bad of [1, "1.0", "-0.00", "10.00"]) {
    if (validator.validate({ value: bad }, s1).valid) {
      throw new Error(`Exact-numbers probe failed: accepted invalid payload (${typeof bad})`);
    }
  }

  // Probe 2: tightened maximum "1.99" (defeats static regex / stale cache spoofing)
  const s2 = jsonSchemaToTypeBox(probeSchema("1.99"));
  if (!validator.validate({ value: "1.99" }, s2).valid) {
    throw new Error("Exact-numbers probe failed: rejected boundary '1.99'");
  }
  if (validator.validate({ value: "2.00" }, s2).valid) {
    throw new Error("Exact-numbers probe failed: accepted '2.00' above tightened maximum '1.99'");
  }

  // Probe 3: unknown version MUST fail schema load
  let rejectedVersion = false;
  try {
    jsonSchemaToTypeBox(probeSchema("9.99", 2));
  } catch (error) {
    rejectedVersion = error instanceof apcore.SchemaParseError;
  }
  if (!rejectedVersion) {
    throw new Error("Exact-numbers probe failed: expected SCHEMA_PARSE_ERROR for version 2");
  }
}

let verified = false;

function ensureExactSupport(): void {
  if (!verified) {
    verifyExactNumbersRuntime();
    verified = true;
  }
}

/** Probe once, then check the actual backend before dispatch. */
export function requireExactRuntime(descriptor: unknown, executor?: unknown): boolean {
  const module = descriptor as {
    inputSchema?: unknown; outputSchema?: unknown; input_schema?: unknown; output_schema?: unknown;
  } | null;
  if (!containsExactKeyword(module?.inputSchema ?? module?.input_schema)
      && !containsExactKeyword(module?.outputSchema ?? module?.output_schema)) return false;
  ensureExactSupport();
  if (executor !== undefined && !(executor instanceof apcore.Executor)) {
    const wrapper = executor as { executor?: unknown; registry?: unknown } | null;
    if (!(wrapper?.executor instanceof apcore.Executor) || wrapper.registry !== wrapper.executor.registry) {
      throw new Error("Cannot verify exact-numbers/v1 support for this executor");
    }
  }
  return true;
}

/** Resolve optional APIs only for marked schemas so older Core versions remain usable. */
export function exactCompiler(schema: Record<string, unknown>) {
  ensureExactSupport();
  const runtime = apcore as unknown as {
    validateExactDeclarations(schema: Record<string, unknown>): boolean;
    compileExactRule(parent: Record<string, unknown>): unknown;
    checkExactValue(rule: unknown, value: unknown): { valid: boolean };
  };
  runtime.validateExactDeclarations(schema);
  return (_extension: unknown, parent: Record<string, unknown>) => {
    const rule = runtime.compileExactRule(parent);
    return (value: unknown) => runtime.checkExactValue(rule, value).valid;
  };
}
