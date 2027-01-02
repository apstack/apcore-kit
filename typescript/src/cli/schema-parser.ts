import { writeError } from "./embedded-scope.js";
/**
 * JSON Schema -> Commander options mapping.
 *
 * Protocol spec: Schema-driven argument parsing
 */

import { resolve } from "node:path";
import { InvalidArgumentError } from "commander";
import type { OptionConfig } from "./main.js";
import { EXIT_CODES, InvalidCliInputError, SchemaValidationError } from "./errors.js";
import { exitWith } from "./exit.js";
import { readInputText } from "./input-limits.js";
import { warn as logWarn } from "./logger.js";
import { isNullableBoolean, structuredOptionTypes } from "./ref-resolver.js";

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/** Sentinel type marker for boolean flags. */
const BOOLEAN_FLAG = Symbol("BOOLEAN_FLAG");

// Commander interpolates the raw argument when it catches InvalidArgumentError.
// Translate this marker to a Commander diagnostic only after parsing unwinds.
export class SensitiveArgumentError extends InvalidCliInputError {}

type TypeResult = "string" | "int" | "float" | typeof BOOLEAN_FLAG | "file";

/**
 * Map JSON Schema type to a type identifier.
 */
export function mapType(propName: string, propSchema: Record<string, unknown>): TypeResult {
  let schemaType: string | undefined;
  if (isNullableBoolean(propSchema.type)) {
    schemaType = "boolean";
  } else if (typeof propSchema.type === "string") {
    schemaType = propSchema.type;
  } else if (Array.isArray(propSchema.type)) {
    const nonNull = propSchema.type.filter((t): t is string => typeof t === "string" && t !== "null");
    if (nonNull.length === 1 && propSchema.type.every((t) => t === "null" || t === nonNull[0])) {
      schemaType = nonNull[0];
    }
  }

  // Check file convention
  if (
    schemaType === "string" &&
    (propName.endsWith("_file") || propSchema["x-cli-file"] === true)
  ) {
    return "file";
  }

  const typeMap: Record<string, TypeResult> = {
    string: "string",
    integer: "int",
    number: "float",
    boolean: BOOLEAN_FLAG,
    object: "string",
    array: "string",
  };

  // Cross-SDK parity (D11-02): warn on a missing or unknown schema type before
  // defaulting to string, mirroring Python schema_parser._map_type and Rust
  // schema_parser::map_type. Without this the TS SDK silently swallows a
  // typo'd or absent `type`, giving operators no diagnostic.
  if (!schemaType) {
    logWarn(`No type specified for property '${propName}', defaulting to string.`);
    return "string";
  }

  const mapped = typeMap[schemaType];
  if (mapped === undefined) {
    logWarn(
      `Unknown schema type '${schemaType}' for property '${propName}', defaulting to string.`,
    );
    return "string";
  }
  return mapped;
}

/**
 * Extract help text from schema property, preferring x-llm-description.
 */
export function extractHelp(propSchema: Record<string, unknown>, maxLength = 1000): string | undefined {
  let text = propSchema["x-llm-description"] as string | undefined;
  if (!text) {
    text = propSchema.description as string | undefined;
  }
  if (!text) {
    return undefined;
  }
  if (maxLength > 0 && text.length > maxLength) {
    return text.slice(0, maxLength - 3) + "...";
  }
  return text;
}

function parseStructuredValue(value: string, flag: string, types: readonly string[]): unknown {
  let decoded: unknown;
  try {
    decoded = JSON.parse(value);
  } catch {
    throw new SchemaValidationError(`${flag} must contain valid JSON.`);
  }
  const type = decoded === null ? "null" : Array.isArray(decoded) ? "array" : typeof decoded;
  if (!types.includes(type)) throw new SchemaValidationError(`${flag} must be JSON of type ${types.join(" or ")}.`);
  return decoded;
}

const POSITIONAL_TYPES = new Set(["string", "integer", "number"]);
const SCALAR_ITEM_TYPES = new Set([...POSITIONAL_TYPES, "boolean"]);
const INTEGER_ARGUMENT = /^[+-]?\d+$/u;
const NUMBER_ARGUMENT = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/u;

type SchemaFlag = [option: OptionConfig, key: string];

export function getPositionalOptions(schema: Record<string, unknown>, flags: SchemaFlag[]): SchemaFlag[] {
  const properties = (schema.properties ?? {}) as Record<string, Record<string, unknown>>;
  const byIndex = new Map<number, SchemaFlag>();
  for (const flag of flags) {
    const [option, key] = flag;
    const property = properties[option.name];
    if (!Object.hasOwn(property, "x-cli-positional")) continue;
    const index = property["x-cli-positional"];
    if (typeof index !== "number" || !Number.isSafeInteger(index) || index < 1 || byIndex.has(index)) {
      throw new SchemaValidationError("x-cli-positional indices must be unique positive integers.");
    }
    if (typeof property.type !== "string" || !POSITIONAL_TYPES.has(property.type)) {
      throw new SchemaValidationError(`x-cli-positional is only supported on scalar property '${option.name}'.`);
    }
    if (option.parseArg && !option.choices && (property.type === "integer" || property.type === "number")) {
      const integer = property.type === "integer";
      const sensitive = property["x-sensitive"] === true;
      const pattern = integer ? INTEGER_ARGUMENT : NUMBER_ARGUMENT;
      const parseArg = (value: string): number => {
        const number = Number(value);
        if (!pattern.test(value) || !(integer ? Number.isSafeInteger(number) : Number.isFinite(number))) {
          if (sensitive) {
            throw new SensitiveArgumentError(
              integer ? `Expected an integer for '${option.name}'.` : `Expected a finite number for '${option.name}'.`,
            );
          }
          throw new InvalidArgumentError(integer ? "Expected an integer." : "Expected a finite number.");
        }
        return number;
      };
      byIndex.set(index, [{ ...option, parseArg }, key]);
    } else {
      byIndex.set(index, flag);
    }
  }
  const positionals: SchemaFlag[] = [];
  for (let index = 1; index <= byIndex.size; index += 1) {
    const option = byIndex.get(index);
    if (!option) throw new SchemaValidationError("x-cli-positional indices must be consecutive starting at 1.");
    positionals.push(option);
  }
  return positionals;
}

export async function decodeStructuredFlag(
  option: OptionConfig,
  value: string | string[],
  inputLimit: number | undefined,
): Promise<unknown> {
  const flag = option.flags.split(" ")[0];
  const parse = option.parseStructuredArg;
  if (!parse) throw new SchemaValidationError(`${flag} has no structured input parser.`);
  if (Array.isArray(value)) {
    if (value.length === 1 && value[0].trimStart().startsWith("[")) return parse(value[0]);
    const type = option.structuredArrayItemType;
    if (!type) throw new SchemaValidationError(`${flag} does not support repeated inputs.`);
    if (type === "string") return value;
    return value.map(item => {
      const expectedType = type === "integer" ? "number" : type;
      const decoded = parseStructuredValue(item, flag, [expectedType]);
      if (typeof decoded === "number" && (!Number.isFinite(decoded) || (type === "integer" && !Number.isInteger(decoded)))) {
        throw new SchemaValidationError(`${flag} must contain a finite ${type}.`);
      }
      return decoded;
    });
  }
  if (option.structuredFileInput && value.startsWith("@")) {
    try {
      value = await readInputText(resolve(value.slice(1)), `file for '${flag}'`, inputLimit);
    } catch (error) {
      if (error instanceof InvalidCliInputError) throw new SchemaValidationError(error.message);
      throw error;
    }
  }
  return parse(value);
}

// ---------------------------------------------------------------------------
// schemaToCliOptions
// ---------------------------------------------------------------------------

/** Reserved CLI option names that cannot be used by schema properties. */
const RESERVED_NAMES = new Set([
  "input", "yes", "large_input", "max_input_bytes", "max-input-bytes", "format", "fields", "sandbox",
  "all_options", "dry_run", "trace", "stream", "strict_stream", "strict-stream", "strategy",
  "approval_timeout", "approval_token",
]);

/**
 * Convert a JSON Schema `properties` object into an array of
 * Commander option configurations.
 */
export function schemaToCliOptions(
  schema: Record<string, unknown>,
  maxHelpLength = 1000,
  names: Readonly<Record<string, string>> = {},
): OptionConfig[] {
  const properties = (schema.properties ?? {}) as Record<
    string,
    Record<string, unknown>
  >;
  const requiredList = (schema.required ?? []) as string[];
  const options: OptionConfig[] = [];
  const flagNames: Record<string, string> = {};

  // Cross-SDK parity (D11-W4): warn when a name appears in `required` but
  // has no matching entry in `properties`. Mirrors Python schema_parser.py
  // (lines 93-98) and Rust schema_parser.rs (lines 220-228); without this
  // loop schemas like `{required: ["foo"]}` with no `properties.foo` parse
  // silently in the TS SDK only.
  for (const reqName of requiredList) {
    if (!(reqName in properties)) {
      logWarn(
        `Required property '${reqName}' not found in properties, skipping.`,
      );
    }
  }

  for (const [propName, propSchema] of Object.entries(properties)) {
    const flagBase = Object.hasOwn(names, propName) ? names[propName] : propName.replace(/_/g, "-");
    const flagName = "--" + flagBase;

    // Reserved name check (must precede collision check to match Python/Rust).
    // Exit 48 (SCHEMA_CIRCULAR_REF — the protocol-spec slot for schema-validity
    // errors) for cross-SDK parity with Python sys.exit(48) and Rust
    // SchemaParserError::ReservedPropertyName → CliError::SchemaParserFailure.
    // Audit D11-NEW-005 (2026-05-08).
    if (RESERVED_NAMES.has(flagBase.replace(/-/g, "_"))) {
      writeError(
        `Error: Module schema property '${propName}' conflicts with a reserved CLI option name. Rename the property.\n`,
      );
      exitWith(EXIT_CODES.SCHEMA_CIRCULAR_REF);
    }

    // Collision detection — exit 48 per spec (docs/features/schema-parser.md
    // Contract: schema_to_click_options Errors), matching Python sys.exit(48)
    // at schema_parser.py:116. Audit D11-NEW-004 (2026-05-08).
    if (flagName in flagNames) {
      writeError(
        `Error: Flag name collision: properties '${propName}' and '${flagNames[flagName]}' both map to '${flagName}'.\n`,
      );
      exitWith(EXIT_CODES.SCHEMA_CIRCULAR_REF);
    }
    flagNames[flagName] = propName;

    const structuredTypes = structuredOptionTypes(propSchema.type);
    const typeResult = structuredTypes ? "string" : mapType(propName, propSchema);
    const isRequired = requiredList.includes(propName);
    const helpBase = extractHelp(propSchema, maxHelpLength);
    const helpText = isRequired
      ? (helpBase ? helpBase + " " : "") + "[required]"
      : helpBase ?? "";
    const defaultValue = propSchema.default as unknown;

    if (structuredTypes) {
      const itemType = (propSchema.items as Record<string, unknown> | undefined)?.type;
      const repeated = propSchema.type === "array" && typeof itemType === "string" && SCALAR_ITEM_TYPES.has(itemType);
      const allowFile = propSchema.type === "object";
      options.push({
        name: propName,
        flags: `${flagName} <${repeated ? "VALUE|JSON" : allowFile ? "JSON|@FILE" : "json"}>`,
        description: helpText,
        defaultValue,
        required: isRequired,
        parseStructuredArg: value => parseStructuredValue(value, flagName, structuredTypes),
        structuredArrayItemType: repeated ? itemType : undefined,
        structuredFileInput: allowFile,
      });
    } else if (typeResult === BOOLEAN_FLAG) {
      // Boolean flag pair: --flag/--no-flag
      // Cross-SDK parity (D11-005): Rust schema_parser.rs:272 also tracks
      // the auto-generated `--no-<flag>` name in the collision map so a
      // schema pairing a boolean ``force`` with a non-boolean ``no_force``
      // is rejected at parse time. Without this, the second property
      // silently shadows the negation flag.
      const noFlag = `--no-${flagBase}`;
      if (noFlag in flagNames) {
        writeError(
          `Error: Flag name collision: boolean property '${propName}' auto-generates '${noFlag}' which is already used by property '${flagNames[noFlag]}'.\n`,
        );
        // Audit D11-NEW-004 (2026-05-08): exit 48 per spec, matching
        // Python sys.exit(48) at schema_parser.py:137.
        exitWith(EXIT_CODES.SCHEMA_CIRCULAR_REF);
      }
      flagNames[noFlag] = propName;
      options.push({
        name: propName,
        flags: `--${flagBase}, --no-${flagBase}`,
        description: helpText,
        defaultValue,
        required: isRequired,
        isBooleanFlag: true,
      });
    } else if ("enum" in propSchema && Array.isArray(propSchema.enum)) {
      const enumValues = propSchema.enum as unknown[];
      if (enumValues.length === 0) {
        // Empty enum — fall back to plain string option
        options.push({
          name: propName,
          flags: `${flagName} <value>`,
          description: helpText,
          defaultValue,
          required: isRequired,
        });
      } else {
        const stringValues = enumValues.map(String);
        const enumOriginalTypes: Record<string, string> = Object.create(null);
        const enumMembers: Record<string, unknown[]> = Object.create(null);
        for (const v of enumValues) {
          const k = String(v);
          (enumMembers[k] ??= []).push(v);
          if (typeof v === "number" && Number.isInteger(v)) {
            enumOriginalTypes[k] = "int";
          } else if (typeof v === "number") {
            enumOriginalTypes[k] = "float";
          } else if (typeof v === "boolean") {
            enumOriginalTypes[k] = "bool";
          }
        }
        options.push({
          name: propName,
          flags: `${flagName} <value>`,
          description: helpText,
          defaultValue:
            defaultValue !== undefined ? String(defaultValue) : undefined,
          required: isRequired,
          choices: stringValues,
          parseArg: propSchema["x-sensitive"] === true ? (value: string) => {
            if (!stringValues.includes(value)) throw new SensitiveArgumentError(`Invalid choice for '${flagName}'.`);
            return value;
          } : undefined,
          enumOriginalTypes:
            Object.keys(enumOriginalTypes).length > 0
              ? enumOriginalTypes
              : undefined,
          enumMembers,
        });
      }
    } else {
      // Standard option
      let parseArg: ((value: string) => unknown) | undefined;
      const sensitive = propSchema["x-sensitive"] === true;
      if (typeResult === "int") {
        parseArg = (v: string) => {
          const n = Number(v);
          if (!INTEGER_ARGUMENT.test(v) || !Number.isSafeInteger(n)) {
            if (sensitive) throw new SensitiveArgumentError(`Invalid integer for '${flagName}'.`);
            throw new InvalidArgumentError(`Invalid integer: ${v}`);
          }
          return n;
        };
      } else if (typeResult === "float") {
        parseArg = (v: string) => {
          const n = Number(v);
          if (!NUMBER_ARGUMENT.test(v) || !Number.isFinite(n)) {
            if (sensitive) throw new SensitiveArgumentError(`Invalid number for '${flagName}'.`);
            throw new InvalidArgumentError(`Invalid number: ${v}`);
          }
          return n;
        };
      }
      options.push({
        name: propName,
        flags: `${flagName} <value>`,
        description: helpText,
        defaultValue,
        required: isRequired,
        parseArg,
      });
    }
  }

  return options;
}
