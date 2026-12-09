/**
 * Minimal explicit bounded filesystem discovery for `apcore-kit/toolkit`.
 *
 * Provides `scanExtensions`, `scanMultiRoot`, and `FilesystemDiscoverer` with:
 * - Strict realpath confinement when following symlinks
 * - Bounded traversal depth and file count
 * - ZERO retired reflection magic (`multi-class`, `entry-point`, `dependencies`, `conflicts`)
 * - ZERO OS file-watching (OS file watching)
 */

import { existsSync, lstatSync, readdirSync, realpathSync, statSync } from 'node:fs';
import { extname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import { ModuleError, Registry, type Module } from 'apcore-js';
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
  const rootResolved = isAbsolute(root) ? root : resolve(root);
  if (!existsAndIsDir(rootResolved)) {
    throw new ModuleError(
      'CONFIG_NOT_FOUND',
      `Extensions root directory does not exist: ${rootResolved}`,
      { path: rootResolved },
    );
  }

  const patterns = ignorePatterns.filter((p) => p !== '');
  const rootReal = realpathSync.native(rootResolved);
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
          realTarget = realpathSync.native(entryPath);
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
          realDir = realpathSync.native(entryPath);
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
          realFile = realpathSync.native(entryPath);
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
  roots: readonly string[],
  options: ScanExtensionsOptions = {},
): DiscoveredExtension[] {
  const maxDepth = options.maxDepth ?? DEFAULT_MAX_DEPTH;
  const maxFiles = options.maxFiles ?? DEFAULT_MAX_FILES;
  const followSymlinks = options.followSymlinks ?? false;
  const ignorePatterns = options.ignorePatterns ?? [];

  const merged: DiscoveredExtension[] = [];
  const seenIds = new Set<string>();

  for (const root of roots) {
    if (!existsAndIsDir(resolve(root))) continue;
    const remaining = maxFiles - merged.length;
    if (remaining <= 0) break;
    const entries = scanExtensions(root, maxDepth, followSymlinks, ignorePatterns, remaining);
    for (const entry of entries) {
      if (seenIds.has(entry.moduleId)) continue;
      seenIds.add(entry.moduleId);
      merged.push(entry);
    }
  }

  return merged.sort((a, b) => a.moduleId.localeCompare(b.moduleId));
}

export interface FilesystemDiscovererOptions extends ScanExtensionsOptions {
  /** One or more root directories to scan. */
  roots: readonly string[];
  /** Optional custom loader turning a discovered file into an apcore Module. */
  moduleLoader?: (entry: DiscoveredExtension) => Promise<Module | null>;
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
  roots: readonly string[],
  options: Omit<FilesystemDiscovererOptions, 'roots'> = {},
): Promise<Registry> {
  for (const root of roots) {
    if (!existsSync(root)) {
      throw new Error(`Extensions root does not exist: ${root}`);
    }
  }
  const discoverer = new FilesystemDiscoverer({ roots, ...options });
  const registry = new Registry();
  registry.setDiscoverer({
    discover: async () =>
      (await discoverer.discover()).map(([moduleId, module]) => ({ moduleId, module })),
  });
  await registry.discover();
  return registry;
}
