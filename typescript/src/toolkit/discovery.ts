/**
 * Minimal explicit bounded filesystem discovery for `apcore-kit/toolkit`.
 *
 * Provides `scanExtensions`, `scanMultiRoot`, and `FilesystemDiscoverer` with:
 * - Strict realpath confinement when following symlinks
 * - Bounded traversal depth and file count
 * - Explicit module exports and optional metadata sidecars
 */

import { requireExactRuntime } from "../internal/exact-numbers.js";
import { lstatSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { basename, dirname, extname, join, relative, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import {
  InvalidInputError,
  ModuleError,
  Registry,
  isEphemeralModuleId,
  type Module,
} from 'apcore-js';
import { ConfigError } from '../config/errors.js';
import { createNodeLifecycleCallbacks } from '../internal/node-lifecycle.js';
import { resolvePhysicalPath } from '../internal/realpath.js';
import { loadYamlParser } from '../internal/optional-yaml.js';
import { matchesBindingPattern } from './binding-loader.js';
import { isWithinDirectory } from './schema-loader.js';

const SKIP_DIR_NAMES = new Set(['node_modules', '__pycache__', '.git']);
const VALID_EXTENSIONS = new Set(['.ts', '.js', '.mjs', '.cjs']);
const SKIP_SUFFIXES = ['.d.ts', '.test.ts', '.test.js', '.spec.ts', '.spec.js'];
const DEFAULT_MAX_DEPTH = 8;
const DEFAULT_MAX_FILES = 10_000;

export interface DiscoveredExtension {
  readonly moduleId: string;
  readonly filePath: string;
  readonly root: string;
}

export interface ScanExtensionsOptions {
  maxDepth?: number;
  maxFiles?: number;
  followSymlinks?: boolean;
  ignorePatterns?: readonly string[];
}

export type ExtensionRoot = string | { readonly root: string; readonly namespace?: string };

function existsAndIsDir(targetPath: string): boolean {
  try {
    return statSync(targetPath).isDirectory();
  } catch {
    return false;
  }
}

function filePathToModuleId(rootReal: string, fileReal: string): string {
  const rel = relative(rootReal, fileReal);
  const ext = extname(rel);
  const withoutExt = ext ? rel.slice(0, -ext.length) : rel;
  const parts = withoutExt
    .split(sep)
    .filter((p) => p.length > 0 && p !== 'index');
  return parts.join('.');
}

/**
 * Scan a single extension root directory with bounded depth and file count.
 * Returns discovered entries sorted deterministically by `moduleId`.
 */
export function scanExtensions(
  root: string,
  maxDepth: number = DEFAULT_MAX_DEPTH,
  followSymlinks: boolean = false,
  ignorePatterns: readonly string[] = [],
  maxFiles: number = DEFAULT_MAX_FILES,
): DiscoveredExtension[] {
  const rootResolved = resolvePhysicalPath(root);
  if (!existsAndIsDir(rootResolved)) {
    throw new ModuleError(
      'CONFIG_NOT_FOUND',
      `Extensions root directory does not exist: ${rootResolved}`,
      { path: rootResolved },
    );
  }

  const patterns = ignorePatterns.filter((p) => p !== '');
  const rootReal = resolvePhysicalPath(rootResolved);
  const visitedRealPaths = new Set<string>([rootReal]);
  const results: DiscoveredExtension[] = [];
  const seenIds = new Set<string>();
  const seenIdsLower = new Set<string>();

  function scanDir(dirPath: string, depth: number): void {
    if (depth > maxDepth || results.length >= maxFiles) return;

    let entries: string[];
    try {
      entries = readdirSync(dirPath).sort();
    } catch {
      return;
    }

    for (const name of entries) {
      if (results.length >= maxFiles) break;
      if (name.startsWith('.') || name.startsWith('_')) continue;
      if (SKIP_DIR_NAMES.has(name)) continue;
      if (patterns.some((pattern) => matchesBindingPattern(pattern, name))) continue;

      const entryPath = join(dirPath, name);
      let lstat;
      try {
        lstat = lstatSync(entryPath);
      } catch {
        continue;
      }

      const isSymlink = lstat.isSymbolicLink();
      let isDir = false;
      let isFile = false;

      if (isSymlink) {
        if (!followSymlinks) continue;
        let realTarget: string;
        let targetStat;
        try {
          realTarget = resolvePhysicalPath(entryPath);
          targetStat = statSync(realTarget);
        } catch {
          continue;
        }
        if (!isWithinDirectory(rootReal, realTarget)) continue;
        isDir = targetStat.isDirectory();
        isFile = targetStat.isFile();
      } else {
        isDir = lstat.isDirectory();
        isFile = lstat.isFile();
      }

      if (isDir) {
        let realDir: string;
        try {
          realDir = resolvePhysicalPath(entryPath);
        } catch {
          continue;
        }
        if (visitedRealPaths.has(realDir)) continue;
        visitedRealPaths.add(realDir);
        scanDir(entryPath, depth + 1);
      } else if (isFile) {
        const ext = extname(name);
        if (!VALID_EXTENSIONS.has(ext)) continue;
        if (SKIP_SUFFIXES.some((suffix) => name.endsWith(suffix))) continue;

        let realFile: string;
        try {
          realFile = resolvePhysicalPath(entryPath);
        } catch {
          continue;
        }
        if (!isWithinDirectory(rootReal, realFile)) continue;

        const moduleId = filePathToModuleId(rootReal, realFile);
        if (!moduleId) continue;

        const lower = moduleId.toLowerCase();
        if (seenIds.has(moduleId) || seenIdsLower.has(lower)) continue;

        seenIds.add(moduleId);
        seenIdsLower.add(lower);
        results.push({
          moduleId,
          filePath: realFile,
          root: rootReal,
        });
      }
    }
  }

  scanDir(rootReal, 0);
  return results.sort((a, b) => a.moduleId.localeCompare(b.moduleId));
}

/**
 * Scan multiple extension roots in priority order (earlier roots take
 * precedence on duplicate `moduleId`).
 */
export function scanMultiRoot(
  roots: readonly ExtensionRoot[],
  options: ScanExtensionsOptions = {},
): DiscoveredExtension[] {
  const maxDepth = options.maxDepth ?? DEFAULT_MAX_DEPTH;
  const maxFiles = options.maxFiles ?? DEFAULT_MAX_FILES;
  const followSymlinks = options.followSymlinks ?? false;
  const ignorePatterns = options.ignorePatterns ?? [];

  const merged: DiscoveredExtension[] = [];
  const seenIds = new Set<string>();
  const namespaces = new Set<string>();

  for (const entry of roots) {
    const namespace = typeof entry === 'string' ? undefined : entry.namespace;
    if (namespace !== undefined) {
      const key = namespace.toLowerCase();
      if (namespaces.has(key)) throw new InvalidInputError(`Duplicate extension namespace '${namespace}'`);
      namespaces.add(key);
    }
  }
  for (const rootEntry of roots) {
    const root = typeof rootEntry === 'string' ? rootEntry : rootEntry.root;
    const namespace = typeof rootEntry === 'string' ? undefined : rootEntry.namespace;
    if (!existsAndIsDir(root)) continue;
    const remaining = maxFiles - merged.length;
    if (remaining <= 0) break;
    const entries = scanExtensions(root, maxDepth, followSymlinks, ignorePatterns, remaining);
    for (const entry of entries) {
      const moduleId = namespace ? `${namespace}.${entry.moduleId}` : entry.moduleId;
      const key = moduleId.toLowerCase();
      if (seenIds.has(key)) continue;
      seenIds.add(key);
      merged.push({ ...entry, moduleId });
    }
  }

  return merged.sort((a, b) => a.moduleId.localeCompare(b.moduleId));
}

export interface FilesystemDiscovererOptions extends ScanExtensionsOptions {
  /** One or more root directories to scan. */
  roots: readonly ExtensionRoot[];
  /** Optional custom loader turning a discovered file into an apcore Module. */
  moduleLoader?: (entry: DiscoveredExtension) => Promise<Module | null>;
}

interface DiscoveryConfig {
  readonly projectRoot: string;
  get<T = unknown>(key: string): T | undefined;
  resolvePath(key: string): string | undefined;
  resolvePathValue?(value: string): string;
}

export interface DiscoveryRegistryOptions extends Omit<FilesystemDiscovererOptions, 'roots'> {
  readonly config?: DiscoveryConfig;
  readonly idMapPath?: string;
}

function configuredRoots(config: DiscoveryConfig): readonly ExtensionRoot[] {
  const entries = config.get('extensions.roots');
  if (Array.isArray(entries)) {
    const roots: ExtensionRoot[] = [];
    for (const entry of entries) {
      const root = typeof entry === 'string' ? entry : entry?.root;
      if (typeof root !== 'string' || root.trim() === '') continue;
      const path = config.resolvePathValue?.(root) ?? resolve(config.projectRoot, root);
      const namespace = typeof entry?.namespace === 'string' && entry.namespace !== ''
        ? entry.namespace
        : basename(root);
      roots.push({ root: path, namespace });
    }
    if (roots.length > 0) return roots;
  }
  return [config.resolvePath('extensions.root') ?? resolve(config.projectRoot, 'extensions')];
}

function loadIdMap(file: string): ReadonlyMap<string, string> {
  const parsed: unknown = loadYamlParser('apcore-kit/toolkit').load(readFileSync(file, 'utf8'));
  if (parsed == null) return new Map();
  if (typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new InvalidInputError(`ID map '${file}' must be a YAML mapping`);
  }
  const rows = (parsed as Record<string, unknown>).mappings;
  if (!Array.isArray(rows)) throw new InvalidInputError(`ID map '${file}' must contain a mappings array`);
  const ids = new Map<string, string>();
  for (const row of rows) {
    if (row && typeof row.file === 'string' && typeof row.id === 'string' && row.file && row.id) {
      ids.set(row.file, row.id);
    }
  }
  return ids;
}

function isModuleLike(candidate: unknown): candidate is Module {
  return (
    candidate !== null &&
    typeof candidate === 'object' &&
    typeof (candidate as Record<string, unknown>)['execute'] === 'function'
  );
}

async function defaultLoadModuleFromFile(entry: DiscoveredExtension): Promise<Module | null> {
  const imported = (await import(pathToFileURL(entry.filePath).href)) as Record<string, unknown>;
  const candidate = imported['default'] ?? imported['module'];
  return isModuleLike(candidate) ? candidate : null;
}

function loadModuleMetadata(entry: DiscoveredExtension, followSymlinks: boolean): Record<string, unknown> | undefined {
  const stem = basename(entry.filePath, extname(entry.filePath));
  const sidecar = join(dirname(entry.filePath), `${stem}_meta.yaml`);
  const entryStat = lstatSync(sidecar, { throwIfNoEntry: false });
  if (entryStat === undefined) return undefined;

  let metadataFile = sidecar;
  if (entryStat.isSymbolicLink()) {
    if (!followSymlinks) return undefined;
    try {
      metadataFile = resolvePhysicalPath(sidecar);
    } catch (cause) {
      if (typeof cause === 'object' && cause !== null && 'code' in cause && cause.code === 'ENOENT') return undefined;
      throw cause;
    }
    if (!isWithinDirectory(entry.root, metadataFile) || !statSync(metadataFile).isFile()) return undefined;
  } else if (!entryStat.isFile()) {
    return undefined;
  }

  const content = readFileSync(metadataFile, 'utf8');
  const yaml = loadYamlParser('apcore-kit/toolkit');
  let metadata: unknown;
  try {
    metadata = yaml.load(content);
  } catch (cause) {
    throw new ConfigError(`Invalid YAML in metadata file '${metadataFile}'`, {
      cause: cause instanceof Error ? cause : undefined,
    });
  }
  if (metadata == null) return undefined;
  if (typeof metadata !== 'object' || Array.isArray(metadata)) {
    throw new ConfigError(`Metadata file '${metadataFile}' must be a YAML mapping`);
  }
  return metadata as Record<string, unknown>;
}

/**
 * Minimal explicit bounded `Discoverer` backed by `scanMultiRoot`.
 * Loads only explicit `default` or `module` exports (zero reflection magic, zero OS file watching).
 */
export class FilesystemDiscoverer {
  private readonly _options: FilesystemDiscovererOptions;

  constructor(options: FilesystemDiscovererOptions) {
    this._options = options;
  }

  /** Scan roots without importing files. */
  scan(): DiscoveredExtension[] {
    return scanMultiRoot(this._options.roots, this._options);
  }

  /** Discover and load explicit modules as `[moduleId, Module]` pairs. */
  async discover(): Promise<Array<[string, Module]>> {
    const entries = this.scan();
    const loader = this._options.moduleLoader ?? defaultLoadModuleFromFile;
    const loaded: Array<[string, Module]> = [];
    for (const entry of entries) {
      const mod = await loader(entry);
      if (mod) {
        loaded.push([entry.moduleId, mod]);
      }
    }
    return loaded;
  }
}

/**
 * Build a Core `Registry` populated through `FilesystemDiscoverer`, preserving
 * explicit-only loading (zero reflection magic, zero OS file watching).
 */
export async function createDiscoveryRegistry(
  roots: readonly ExtensionRoot[] | undefined,
  options: DiscoveryRegistryOptions = {},
): Promise<Registry> {
  const { config } = options;
  const effectiveRoots = roots ?? (config ? configuredRoots(config) : ['extensions']);
  for (const rootEntry of effectiveRoots) {
    const root = typeof rootEntry === 'string' ? rootEntry : rootEntry.root;
    if (!existsAndIsDir(root)) {
      throw new Error(`Extensions root does not exist: ${root}`);
    }
  }
  const idMapPath = options.idMapPath ?? config?.resolvePath('id_map.overrides');
  const idMap = idMapPath ? loadIdMap(idMapPath) : new Map<string, string>();
  const followSymlinks = options.followSymlinks ?? config?.get<boolean>('extensions.follow_symlinks') ?? false;
  const discoverer = new FilesystemDiscoverer({
    roots: effectiveRoots,
    maxDepth: options.maxDepth ?? config?.get<number>('extensions.max_depth'),
    followSymlinks,
    ignorePatterns: options.ignorePatterns ?? config?.get<readonly string[]>('extensions.ignore_patterns'),
    maxFiles: options.maxFiles,
  });
  const loader = options.moduleLoader ?? defaultLoadModuleFromFile;
  const registry = new Registry({ lifecycleCallbacks: createNodeLifecycleCallbacks() });
  for (const entry of discoverer.scan()) {
    const file = relative(entry.root, entry.filePath).split(sep).join('/');
    const moduleId = idMap.get(file) ?? entry.moduleId;
    if (isEphemeralModuleId(moduleId)) throw new ModuleError('INVALID_MODULE_ID', `Reserved extension module ID '${moduleId}'`);
    if (registry.has(moduleId)) continue;
    const module = await loader({ ...entry, moduleId });
    if (module) {
      requireExactRuntime(module);
      await registry.register(moduleId, module, undefined, loadModuleMetadata(entry, followSymlinks));
    }
  }
  return registry;
}
