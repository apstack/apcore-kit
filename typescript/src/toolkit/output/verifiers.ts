import { readFileSync, openSync, readSync, closeSync } from 'node:fs';
import { createRequire } from 'node:module';
import { loadYamlParser } from "../../internal/optional-yaml.js";
import type { ValidateFunction } from 'ajv';
import { canonicalJsonValue } from '../../internal/canonical-json.js';
import { compileOutputSchema, hasFiniteJsonNumbers, outputSchemaDialect } from '../../internal/output-schema.js';
import { ConfigError } from '../../config/errors.js';
import type { Verifier, VerifyResult } from './types.js';

// Re-export runtime-neutral verifier primitives so downstream imports from
// this file (internal and the default package entry) continue to work while
// the browser subpath imports them directly from `verify-core.js` without
// dragging in the Node-only code below.
export { RegistryVerifier, runVerifierChain } from './verify-core.js';

const _require = createRequire(import.meta.url);

function loadTypeScript(): typeof import('typescript') | null {
  try {
    return _require('typescript') as typeof import('typescript');
  } catch {
    return null;
  }
}

function loadAjv(schema: Record<string, unknown>): typeof import('ajv').default {
  try {
    const dialect = outputSchemaDialect(schema.$schema);
    if (dialect === 'draft2020') return (_require('ajv/dist/2020.js') as typeof import('ajv/dist/2020.js')).default;
    if (dialect === 'draft2019') return (_require('ajv/dist/2019.js') as typeof import('ajv/dist/2019.js')).default;
    return (_require('ajv') as typeof import('ajv')).default;
  } catch (cause) {
    if ((cause as NodeJS.ErrnoException).code !== 'MODULE_NOT_FOUND') throw cause;
    throw new ConfigError('apcore-kit/toolkit JSON schema verification requires ajv. Run npm install ajv or pnpm add ajv in the host project.', {
      cause: cause instanceof Error ? cause : undefined,
    });
  }
}

export class YAMLVerifier implements Verifier {
  verify(path: string, _moduleId: string): VerifyResult {
    if (!path) return { ok: true };
    try {
      const content = readFileSync(path, 'utf-8');
      const doc = loadYamlParser("apcore-kit/toolkit").load(content) as Record<string, unknown>;
      if (doc == null || typeof doc !== 'object') {
        return { ok: false, error: 'YAML parsed to non-object value' };
      }
      if (!('bindings' in doc)) {
        return { ok: false, error: 'Missing required "bindings" key' };
      }
      const bindings = (doc as Record<string, unknown>).bindings;
      if (!Array.isArray(bindings) || bindings.length === 0) {
        return { ok: false, error: 'bindings array is empty' };
      }
      for (let i = 0; i < bindings.length; i++) {
        const entry = bindings[i] as Record<string, unknown>;
        for (const field of ['module_id', 'target'] as const) {
          if (typeof entry[field] !== 'string' || (entry[field] as string).trim() === '') {
            return { ok: false, error: `Missing or empty required field '${field}' in binding[${i}]` };
          }
        }
      }
      return { ok: true };
    } catch (err) {
      return { ok: false, error: `YAML parse error: ${(err as Error).message}`, cause: err };
    }
  }
}

function _flattenDiagnosticMessage(msg: unknown, depth = 0): string {
  if (depth > 32) return '[...]';
  if (typeof msg === 'string') return msg;
  if (typeof msg === 'object' && msg !== null && 'messageText' in msg) {
    const chain = msg as { messageText: unknown; next?: unknown[] };
    const parts = [_flattenDiagnosticMessage(chain.messageText, depth + 1)];
    if (Array.isArray(chain.next)) {
      for (const sub of chain.next) {
        parts.push(_flattenDiagnosticMessage(sub, depth + 1));
      }
    }
    return parts.join(': ');
  }
  return String(msg);
}

export class SyntaxVerifier implements Verifier {
  verify(path: string, _moduleId: string): VerifyResult {
    if (!path) return { ok: true };
    try {
      const content = readFileSync(path, 'utf-8');
      if (content.trim().length === 0) {
        return { ok: false, error: 'File is empty' };
      }
      // Use the TypeScript compiler to parse and check for syntax errors.
      const ts = loadTypeScript();
      if (ts === null) {
        return { ok: false, error: 'typescript package required for syntax verification' };
      }
      const program = ts.createProgram([path], {
        noLib: true,
        noResolve: true,
        skipLibCheck: true,
        strict: false,
      });
      const sourceFile = program.getSourceFile(path);
      if (!sourceFile) {
        return { ok: false, error: 'TypeScript compiler could not load file' };
      }
      const diagnostics = program.getSyntacticDiagnostics(sourceFile);
      if (diagnostics.length > 0) {
        const text = _flattenDiagnosticMessage(diagnostics[0].messageText);
        return { ok: false, error: `Syntax error: ${text}` };
      }
      return { ok: true };
    } catch (err) {
      return { ok: false, error: `Read error: ${(err as Error).message}`, cause: err };
    }
  }
}

export class MagicBytesVerifier implements Verifier {
  private readonly expected: Buffer;

  constructor(expected: Buffer) {
    this.expected = expected;
  }

  verify(path: string, _moduleId: string): VerifyResult {
    if (!path) return { ok: true };
    let fd: number | undefined;
    try {
      fd = openSync(path, 'r');
      const buf = Buffer.alloc(this.expected.length);
      const bytesRead = readSync(fd, buf, 0, this.expected.length, 0);
      if (bytesRead < this.expected.length || !buf.equals(this.expected)) {
        return { ok: false, error: 'File header does not match expected magic bytes' };
      }
      return { ok: true };
    } catch (err) {
      return { ok: false, error: `Read error: ${(err as Error).message}`, cause: err };
    } finally {
      if (fd !== undefined) { try { closeSync(fd); } catch { /* ignore */ } }
    }
  }
}

export class JSONVerifier implements Verifier {
  private readonly validate?: ValidateFunction;
  private readonly schemaError?: VerifyResult;

  constructor(schema?: Record<string, unknown>) {
    if (schema == null) return;
    try {
      const snapshot = canonicalJsonValue(schema, true) as Record<string, unknown>;
      this.validate = compileOutputSchema(snapshot, loadAjv(snapshot));
    } catch (cause) {
      if (cause instanceof ConfigError) throw cause;
      this.schemaError = { ok: false, error: 'Invalid or unsupported JSON schema', cause };
    }
  }

  verify(path: string, _moduleId: string): VerifyResult {
    if (!path) return { ok: true };
    let content: string;
    try {
      content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(readFileSync(path));
    } catch (err) {
      return { ok: false, error: `Read error: ${(err as Error).message}`, cause: err };
    }
    let data: unknown;
    try {
      data = JSON.parse(content);
      if (!hasFiniteJsonNumbers(data)) throw new SyntaxError('Non-finite JSON number');
    } catch (err) {
      return { ok: false, error: `JSON parse error: ${(err as Error).message}`, cause: err };
    }
    if (this.schemaError) return this.schemaError;
    if (this.validate) {
      try {
        if (!this.validate(data)) {
          const issue = this.validate.errors?.[0];
          return { ok: false, error: `JSON schema validation failed at ${issue?.instancePath ?? ""} (${issue?.keyword ?? "unknown"})` };
        }
      } catch (cause) {
        return { ok: false, error: 'JSON schema validation failed', cause };
      } finally {
        this.validate.errors = null;
      }
    }
    return { ok: true };
  }
}
