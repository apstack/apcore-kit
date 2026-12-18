/**
 * Filesystem schema loader and path-confined `$ref` loader for `apcore-kit/toolkit`.
 *
 * Per the 0.3 Layered Architecture contract (§2.2 & §4.5):
 * - Kit handles filesystem loading (`*.schema.yaml`, relative file `$ref`,
 *   `apcore://` canonical refs) and strict realpath-based path confinement.
 * - Loaded documents are handed to Core's pure in-memory `InMemoryRefResolver`
 *   so Core remains the single authority for `SCHEMA_CIRCULAR_REF` and
 *   `SCHEMA_MAX_DEPTH_EXCEEDED`.
 */

import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { resolvePhysicalPath } from '../internal/realpath.js';
import * as nodePath from 'node:path';
import { dirname, isAbsolute, relative, resolve, sep } from 'node:path';
import { loadYamlParser } from "../internal/optional-yaml.js";
import {
  InMemoryRefResolver,
  SchemaNotFoundError,
  SchemaParseError,
  jsonSchemaToTypeBox,
  negotiateDocumentVersion,
  sortedKeysStringify,
  type ResolvedSchema,
  type SchemaDefinition,
} from 'apcore-js';

type NativeSchema = ResolvedSchema['schema'];

export interface SchemaConfigLike {
  get(key: string, defaultValue?: unknown): unknown;
  resolvePath?(value: string): string | undefined;
  resolvePathValue?(value: string): string;
}

const CANONICAL_ID_RE = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/;

/**
 * Check whether `candidate` resides inside `root` (both should be realpath-resolved).
 */
export function isWithinDirectory(root: string, candidate: string): boolean {
  const rel = relative(root, candidate);
  if (rel === '') return true;
  if (rel === '..' || rel.startsWith(`..${sep}`) || rel.startsWith('../') || isAbsolute(rel)) {
    return false;
  }
  return true;
}

/**
 * Resolve `targetPath` through existing filesystem symlinks while preserving
 * non-existent trailing segments so path confinement rejects missing escapes.
 */
function realpathLenient(targetPath: string): string {
  let current = resolve(targetPath);
  const tail: string[] = [];
  for (;;) {
    if (existsSync(current)) {
      const resolved = resolvePhysicalPath(current);
      return tail.length === 0 ? resolved : nodePath.join(resolved, ...tail);
    }
    const parent = dirname(current);
    if (parent === current) return resolve(targetPath);
    tail.unshift(nodePath.basename(current));
    current = parent;
  }
}

/**
 * Compute the canonical `.schema.yaml` path for a module ID under `schemasDir`.
 */
export function moduleSchemaPath(schemasDir: string, moduleId: string): string {
  if (!CANONICAL_ID_RE.test(moduleId)) {
    throw new SchemaNotFoundError(`Invalid canonical module ID in schema reference: '${moduleId}'`);
  }
  return resolve(schemasDir, `${moduleId.replace(/\./g, '/')}.schema.yaml`);
}

function deepClone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

/**
 * Compute the SHA-256 hex digest of a canonical JSON serialization of a schema.
 */
export function contentHash(schema: unknown): string {
  return createHash('sha256').update(sortedKeysStringify(schema)).digest('hex');
}

/**
 * Path-confined filesystem `$ref` loader that hands loaded document maps to
 * Core's `InMemoryRefResolver` so Core enforces `SCHEMA_CIRCULAR_REF` and
 * `SCHEMA_MAX_DEPTH_EXCEEDED`.
 */
export class FileRefResolver {
  private readonly _schemasDir: string;
  private readonly _maxDepth: number;
  private readonly _fileCache = new Map<string, Record<string, unknown>>();

  constructor(schemasDir: string, maxDepth = 32) {
    const lexical = resolve(schemasDir);
    this._schemasDir = existsSync(lexical) ? resolvePhysicalPath(lexical) : lexical;
    this._maxDepth = maxDepth;
  }

  get schemasDir(): string {
    return this._schemasDir;
  }

  get maxDepth(): number {
    return this._maxDepth;
  }

  /**
   * Resolve all `$ref` entries in `schema`. Filesystem references are loaded
   * under strict `schemasDir` confinement and delegated to Core's
   * `InMemoryRefResolver`.
   */
  resolve(schema: Record<string, unknown>, currentFile?: string | null): Record<string, unknown> {
    const documents: Record<string, Record<string, unknown>> = {};
    const collectedFiles = new Set<string>();
    const originFile = currentFile ? this._assertWithinSchemasDir(currentFile, currentFile) : null;

    // If an origin file exists on disk, load it so top-level sibling definitions
    // (e.g., `definitions:` alongside `input_schema:`) can also be referenced.
    let originDocId: string | null = null;
    if (originFile && existsSync(originFile)) {
      originDocId = this._docIdForFile(originFile);
      const originRaw = this._loadFile(originFile);
      const originCopy = deepClone(originRaw);
      collectedFiles.add(originFile);
      documents[originDocId] = originCopy;
      this._collectAndRewriteRefs(originCopy, originFile, documents, collectedFiles, originCopy);
    }

    const rootCopy = deepClone(schema);
    this._collectAndRewriteRefs(rootCopy, originFile, documents, collectedFiles, rootCopy, originDocId);

    const coreResolver = new InMemoryRefResolver(documents, { maxDepth: this._maxDepth });
    const resolved = coreResolver.resolve(rootCopy);
    if (typeof resolved === 'boolean') {
      return resolved ? {} : { not: {} };
    }
    return resolved;
  }

  clearCache(): void {
    this._fileCache.clear();
  }

  private _docIdForFile(resolvedPath: string): string {
    return `file://${resolvedPath}`;
  }

  private _assertWithinSchemasDir(rawPath: string, refString: string): string {
    const physical = realpathLenient(rawPath);
    if (!isWithinDirectory(this._schemasDir, physical)) {
      throw new SchemaNotFoundError(
        `Reference '${refString}' resolves outside schemas directory`,
      );
    }
    return physical;
  }

  private _parseExternalRef(refString: string, currentFile: string | null): [string, string] {
    if (refString.startsWith('apcore://')) {
      const remainder = refString.slice('apcore://'.length);
      const parts = remainder.split('/');
      const canonicalId = parts[0] ?? '';
      const pointerParts = parts.slice(1);
      const filePath = moduleSchemaPath(this._schemasDir, canonicalId);
      const pointer = pointerParts.length > 0 ? `/${pointerParts.join('/')}` : '';
      return [this._assertWithinSchemasDir(filePath, refString), pointer];
    }

    const hashIndex = refString.indexOf('#');
    const filePart = hashIndex === -1 ? refString : refString.slice(0, hashIndex);
    const pointer = hashIndex === -1 ? '' : refString.slice(hashIndex + 1);
    const base = currentFile ? dirname(currentFile) : this._schemasDir;
    const candidate = resolve(base, filePart);
    return [this._assertWithinSchemasDir(candidate, refString), pointer];
  }

  private _hasLocalPointer(doc: Record<string, unknown>, pointer: string): boolean {
    if (!pointer || pointer === '/') return true;
    const rawSegments = pointer.split('/');
    const segments = rawSegments[0] === '' ? rawSegments.slice(1) : rawSegments;
    let current: unknown = doc;
    for (const rawSeg of segments) {
      const seg = rawSeg.replace(/~1/g, '/').replace(/~0/g, '~');
      if (
        current !== null &&
        typeof current === 'object' &&
        !Array.isArray(current) &&
        Object.prototype.hasOwnProperty.call(current, seg)
      ) {
        current = (current as Record<string, unknown>)[seg];
      } else {
        return false;
      }
    }
    return true;
  }

  private _collectAndRewriteRefs(
    node: unknown,
    currentFile: string | null,
    documents: Record<string, Record<string, unknown>>,
    collectedFiles: Set<string>,
    rootNode: Record<string, unknown>,
    originDocId?: string | null,
  ): void {
    if (Array.isArray(node)) {
      for (const item of node) {
        this._collectAndRewriteRefs(item, currentFile, documents, collectedFiles, rootNode, originDocId);
      }
      return;
    }
    if (node === null || typeof node !== 'object') {
      return;
    }

    const rec = node as Record<string, unknown>;
    if (typeof rec['$ref'] === 'string') {
      const refStr = rec['$ref'];
      const documentId = rootNode['$id'];
      const selfReference = typeof documentId === 'string' && documentId.length > 0
        && (refStr === documentId || refStr.startsWith(`${documentId}#`));
      if (refStr.startsWith('#')) {
        // Resolve local pointers against the file root before the schema node.
        if (originDocId && refStr.length > 1 && refStr !== '#/') {
          const pointer = refStr.slice(1);
          if (this._hasLocalPointer(documents[originDocId]!, pointer)) {
            rec['$ref'] = `${originDocId}#${pointer}`;
          }
        }
      } else if (!selfReference && !refStr.startsWith('file://')) {
        const [targetFile, pointer] = this._parseExternalRef(refStr, currentFile);
        const docId = this._docIdForFile(targetFile);
        if (!collectedFiles.has(targetFile)) {
          collectedFiles.add(targetFile);
          const loaded = deepClone(this._loadFile(targetFile));
          documents[docId] = loaded;
          this._collectAndRewriteRefs(loaded, targetFile, documents, collectedFiles, loaded);
        }
        rec['$ref'] = pointer ? `${docId}#${pointer}` : docId;
      }
    }

    for (const [key, value] of Object.entries(rec)) {
      if (key === '$ref') continue;
      this._collectAndRewriteRefs(value, currentFile, documents, collectedFiles, rootNode, originDocId);
    }
  }

  private _loadFile(filePath: string): Record<string, unknown> {
    const resolved = resolve(filePath);
    const cached = this._fileCache.get(resolved);
    if (cached !== undefined) return cached;

    if (!existsSync(resolved)) {
      throw new SchemaNotFoundError(resolved);
    }

    const content = readFileSync(resolved, 'utf-8');
    if (!content.trim()) {
      this._fileCache.set(resolved, {});
      return {};
    }

    let parsed: unknown;
    try {
      parsed = loadYamlParser("apcore-kit/toolkit").load(content);
    } catch (err) {
      throw new SchemaParseError(`Invalid YAML in ${resolved}: ${String(err)}`);
    }

    if (parsed === null || parsed === undefined) {
      this._fileCache.set(resolved, {});
      return {};
    }
    if (typeof parsed !== 'object' || Array.isArray(parsed)) {
      throw new SchemaParseError(
        `Schema file ${resolved} must be a YAML mapping, got ${typeof parsed}`,
      );
    }

    const result = parsed as Record<string, unknown>;
    this._fileCache.set(resolved, result);
    return result;
  }
}

export enum SchemaStrategy {
  YAML_FIRST = 'yaml_first',
  NATIVE_FIRST = 'native_first',
  YAML_ONLY = 'yaml_only',
}

type CompiledSchema = Pick<ResolvedSchema, 'jsonSchema' | 'schema'>;

/**
 * Filesystem `*.schema.yaml` loader backed by {@link FileRefResolver} and
 * Core's `InMemoryRefResolver` + `jsonSchemaToTypeBox`.
 */
export class SchemaLoader {
  private readonly _config: SchemaConfigLike | null;
  private readonly _schemasDir: string;
  private readonly _resolver: FileRefResolver;
  private readonly _schemaCache = new Map<string, SchemaDefinition>();
  private readonly _resolvedCache = new Map<string, [ResolvedSchema, ResolvedSchema]>();
  private readonly _contentCache = new Map<string, [CompiledSchema, CompiledSchema]>();

  constructor(config?: SchemaConfigLike | null, schemasDir?: string | null) {
    this._config = config ?? null;
    if (schemasDir != null) {
      const lexical = resolve(schemasDir);
      this._schemasDir = existsSync(lexical) ? resolvePhysicalPath(lexical) : lexical;
    } else {
      const schemaRoot = (config?.get('schema.root', './schemas') as string | undefined) || './schemas';
      const configured = config?.resolvePathValue?.(schemaRoot) ?? config?.resolvePath?.(schemaRoot) ?? resolve(schemaRoot);
      this._schemasDir = existsSync(configured) ? resolvePhysicalPath(configured) : configured;
    }
    const maxDepth = Number(config?.get('schema.max_ref_depth', 32) ?? 32);
    this._resolver = new FileRefResolver(this._schemasDir, maxDepth);
  }

  get schemasDir(): string {
    return this._schemasDir;
  }

  get resolver(): FileRefResolver {
    return this._resolver;
  }

  load(moduleId: string): SchemaDefinition {
    const cached = this._schemaCache.get(moduleId);
    if (cached) return cached;

    const declaredPath = moduleSchemaPath(this._schemasDir, moduleId);
    let filePath: string;
    let physicalRoot: string;
    try {
      filePath = resolvePhysicalPath(declaredPath);
      physicalRoot = resolvePhysicalPath(this._schemasDir);
    } catch {
      throw new SchemaNotFoundError(moduleId);
    }
    if (!isWithinDirectory(physicalRoot, filePath) || !existsSync(filePath)) {
      throw new SchemaNotFoundError(moduleId);
    }

    let data: unknown;
    try {
      data = loadYamlParser("apcore-kit/toolkit").load(readFileSync(filePath, 'utf-8'));
    } catch (err) {
      throw new SchemaParseError(`Invalid YAML in schema for '${moduleId}': ${String(err)}`);
    }

    if (data === null || data === undefined || typeof data !== 'object' || Array.isArray(data)) {
      throw new SchemaParseError(`Schema file for '${moduleId}' is empty or not a mapping`);
    }

    const dataObj = data as Record<string, unknown>;
    const version = dataObj['version'];
    if (version != null && typeof version !== 'string') {
      throw new SchemaParseError(`Schema version for '${moduleId}' must be a string`);
    }
    if (typeof version === 'string') negotiateDocumentVersion(version);
    for (const fieldName of ['input_schema', 'output_schema', 'description']) {
      if (!(fieldName in dataObj)) {
        throw new SchemaParseError(
          `Missing required field: ${fieldName} in schema for '${moduleId}'`,
        );
      }
    }

    const definitions: Record<string, unknown> = {
      ...((dataObj['definitions'] as Record<string, unknown> | undefined) ?? {}),
      ...((dataObj['$defs'] as Record<string, unknown> | undefined) ?? {}),
    };

    const sd: SchemaDefinition = {
      moduleId: (dataObj['module_id'] as string | undefined) ?? moduleId,
      description: dataObj['description'] as string,
      inputSchema: dataObj['input_schema'] as Record<string, unknown>,
      outputSchema: dataObj['output_schema'] as Record<string, unknown>,
      errorSchema: (dataObj['error_schema'] as Record<string, unknown> | undefined) ?? null,
      definitions,
      sourcePath: filePath,
      version: (version as string | undefined) ?? '1.0.0',
      documentation: (dataObj['documentation'] as string | undefined) ?? null,
      schemaUrl: (dataObj['$schema'] as string | undefined) ?? null,
    };

    this._schemaCache.set(moduleId, sd);
    return sd;
  }

  resolve(schemaDef: SchemaDefinition): [ResolvedSchema, ResolvedSchema] {
    const sourcePath = schemaDef.sourcePath ?? null;
    const resolvedInput = this._resolver.resolve(schemaDef.inputSchema, sourcePath);
    const resolvedOutput = this._resolver.resolve(schemaDef.outputSchema, sourcePath);

    return [
      {
        jsonSchema: resolvedInput,
        schema: jsonSchemaToTypeBox(resolvedInput),
        moduleId: schemaDef.moduleId,
        direction: 'input',
      },
      {
        jsonSchema: resolvedOutput,
        schema: jsonSchemaToTypeBox(resolvedOutput),
        moduleId: schemaDef.moduleId,
        direction: 'output',
      },
    ];
  }

  getSchema(
    moduleId: string,
    nativeInputSchema?: NativeSchema | null,
    nativeOutputSchema?: NativeSchema | null,
  ): [ResolvedSchema, ResolvedSchema] {
    const rawStrategy = String(this._config?.get('schema.strategy', 'yaml_first') ?? 'yaml_first');
    const strategy =
      rawStrategy === SchemaStrategy.NATIVE_FIRST
        ? SchemaStrategy.NATIVE_FIRST
        : rawStrategy === SchemaStrategy.YAML_ONLY
          ? SchemaStrategy.YAML_ONLY
          : SchemaStrategy.YAML_FIRST;

    if (strategy === SchemaStrategy.NATIVE_FIRST && nativeInputSchema && nativeOutputSchema) {
      return this._wrapNative(moduleId, nativeInputSchema, nativeOutputSchema);
    }
    try {
      return this._loadAndResolve(moduleId);
    } catch (error) {
      if (
        strategy === SchemaStrategy.YAML_FIRST &&
        error instanceof SchemaNotFoundError &&
        nativeInputSchema &&
        nativeOutputSchema
      ) {
        return this._wrapNative(moduleId, nativeInputSchema, nativeOutputSchema);
      }
      throw error;
    }
  }

  private _loadAndResolve(moduleId: string): [ResolvedSchema, ResolvedSchema] {
    const cached = this._resolvedCache.get(moduleId);
    if (cached) return cached;

    const definition = this.load(moduleId);
    const sourcePath = definition.sourcePath ?? null;
    const input = this._resolver.resolve(definition.inputSchema, sourcePath);
    const output = this._resolver.resolve(definition.outputSchema, sourcePath);
    const digest = contentHash({ input, output });

    let compiled = this._contentCache.get(digest);
    if (!compiled) {
      compiled = [
        { jsonSchema: input, schema: jsonSchemaToTypeBox(input) },
        { jsonSchema: output, schema: jsonSchemaToTypeBox(output) },
      ];
      this._contentCache.set(digest, compiled);
    }

    const result: [ResolvedSchema, ResolvedSchema] = [
      { ...compiled[0], moduleId: definition.moduleId, direction: 'input' },
      { ...compiled[1], moduleId: definition.moduleId, direction: 'output' },
    ];
    this._resolvedCache.set(moduleId, result);
    return result;
  }

  private _wrapNative(
    moduleId: string,
    inputSchema: NativeSchema,
    outputSchema: NativeSchema,
  ): [ResolvedSchema, ResolvedSchema] {
    return [
      {
        jsonSchema: inputSchema as unknown as Record<string, unknown>,
        schema: inputSchema,
        moduleId,
        direction: 'input',
      },
      {
        jsonSchema: outputSchema as unknown as Record<string, unknown>,
        schema: outputSchema,
        moduleId,
        direction: 'output',
      },
    ];
  }

  clearCache(): void {
    this._schemaCache.clear();
    this._resolvedCache.clear();
    this._contentCache.clear();
    this._resolver.clearCache();
  }
}
