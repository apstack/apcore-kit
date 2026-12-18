/**
 * OpenAI structured-outputs strict-mode compatibility detection.
 *
 * Shared zero-heavy-dependency validator owned by `apcore-kit/toolkit` so both
 * `BindingLoader` (preserving `BINDING_STRICT_SCHEMA_INCOMPATIBLE` with zero
 * MCP dependency) and `apcore-kit/mcp` converters share a single implementation.
 *
 * Browser-safe (zero `node:*` or YAML imports).
 *
 * Detection never rewrites the schema. Returned entries are JSON-path-ish
 * descriptors, sorted and de-duplicated so Python, TypeScript, and Rust emit
 * byte-identical lists.
 */

import { BindingStrictSchemaIncompatibleError } from './errors.js';

/** TypeBox schema property recording which JSON Schema keyword a union came from. */
const KEYWORD_MARKER = 'x-apcore-keyword';

const UNSUPPORTED_KEYWORDS: readonly string[] = [
  'allOf',
  'dependentRequired',
  'dependentSchemas',
  'else',
  'if',
  'not',
  'then',
  'oneOf',
  'maxLength',
  'minLength',
  'maxProperties',
  'minProperties',
  'patternProperties',
  'propertyNames',
  'unevaluatedProperties',
  'additionalItems',
  'contains',
  'maxContains',
  'minContains',
  'prefixItems',
  'unevaluatedItems',
  'uniqueItems',
];

/** The nine `format` values OpenAI accepts for strings. */
const SUPPORTED_FORMATS: ReadonlySet<string> = new Set([
  'date-time',
  'time',
  'date',
  'duration',
  'email',
  'hostname',
  'ipv4',
  'ipv6',
  'uuid',
]);

function isSchemaObject(node: unknown): node is Record<string, unknown> {
  return typeof node === 'object' && node !== null && !Array.isArray(node);
}

/**
 * Walk `schema` and return every feature OpenAI structured outputs rejects
 * under `strict: true`.
 *
 * Returned entries are sorted and de-duplicated JSON-path-ish descriptors:
 *   - `$.tags.uniqueItems`   — unsupported keyword at that location
 *   - `$.created.format=uri` — unsupported `format` value
 *   - `$.anyOf`              — `anyOf` used at the root (root must be an object)
 *
 * An empty array means the schema is compatible.
 */
export function detectOpenAiStrictIncompatibilities(schema: Record<string, unknown>): string[] {
  const found: string[] = [];

  const walk = (node: unknown, path: string, isRoot: boolean): void => {
    if (!isSchemaObject(node)) return;

    for (const keyword of UNSUPPORTED_KEYWORDS) {
      if (keyword in node) found.push(`${path}.${keyword}`);
    }

    const markedAs = node[KEYWORD_MARKER];
    if (markedAs === 'oneOf' && !('oneOf' in node)) found.push(`${path}.oneOf`);

    // `anyOf` is supported, but not as the root schema.
    if (isRoot && 'anyOf' in node && markedAs !== 'oneOf') found.push(`${path}.anyOf`);

    const format = node['format'];
    if (typeof format === 'string' && !SUPPORTED_FORMATS.has(format)) {
      found.push(`${path}.format=${format}`);
    }

    const properties = node['properties'];
    if (isSchemaObject(properties)) {
      for (const key of Object.keys(properties).sort()) {
        walk(properties[key], `${path}.${key}`, false);
      }
    }

    const items = node['items'];
    if (isSchemaObject(items)) walk(items, `${path}[]`, false);

    const additionalProperties = node['additionalProperties'];
    if (isSchemaObject(additionalProperties)) {
      walk(additionalProperties, `${path}.additionalProperties`, false);
    }

    for (const combinator of ['anyOf', 'oneOf']) {
      const branches = node[combinator];
      if (Array.isArray(branches)) {
        const label = combinator === 'anyOf' && markedAs === 'oneOf' ? 'oneOf' : combinator;
        branches.forEach((branch, index) => {
          walk(branch, `${path}.${label}[${index}]`, false);
        });
      }
    }

    for (const defsKey of ['$defs', 'definitions']) {
      const defs = node[defsKey];
      if (isSchemaObject(defs)) {
        for (const key of Object.keys(defs).sort()) {
          walk(defs[key], `${path}.${defsKey}.${key}`, false);
        }
      }
    }
  };

  walk(schema, '$', true);
  return [...new Set(found)].sort();
}

/** Alias for {@link detectOpenAiStrictIncompatibilities}. */
export const detectOpenAIStrictIncompatibilities = detectOpenAiStrictIncompatibilities;

/** Options accepted by {@link assertOpenAiStrictCompatible}. */
export interface AssertOpenAiStrictOptions {
  /** Binding `module_id`, used in the error message. */
  readonly moduleId: string;
  /** Prefix applied to every reported feature, e.g. `input` / `output`. */
  readonly side?: string;
  /** Binding file path, for the `{file_path}:{line}:` message prefix. */
  readonly filePath?: string;
  /** Binding file line, for the `{file_path}:{line}:` message prefix. */
  readonly line?: number;
}

/** Alias for {@link AssertOpenAiStrictOptions}. */
export type AssertOpenAIStrictOptions = AssertOpenAiStrictOptions;

/**
 * Throw {@link BindingStrictSchemaIncompatibleError} when `schema` contains any
 * feature OpenAI structured outputs rejects under `strict: true`.
 *
 * No-op for compatible schemas.
 */
export function assertOpenAiStrictCompatible(
  schema: Record<string, unknown>,
  options: AssertOpenAiStrictOptions,
): void {
  const features = detectOpenAiStrictIncompatibilities(schema);
  if (features.length === 0) return;

  const { moduleId, side, filePath, line } = options;
  const labelled = side === undefined ? features : features.map((f) => `${side}:${f}`);
  throw new BindingStrictSchemaIncompatibleError(moduleId, labelled, filePath, line);
}

/** Alias for {@link assertOpenAiStrictCompatible}. */
export const assertOpenAIStrictCompatible = assertOpenAiStrictCompatible;
