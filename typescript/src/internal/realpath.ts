/**
 * Symlink-aware physical path resolution that applies parent segments after
 * resolving each symlink, matching POSIX realpath semantics on Windows too.
 */

import { lstatSync, readlinkSync } from "node:fs";
import * as path from "node:path";

const MAX_SYMLINKS = 64;

function splitComponents(rest: string): string[] {
  return rest.split(process.platform === "win32" ? /[\\/]+/ : /\/+/).filter((part) => part.length > 0);
}

/** Resolve an absolute or relative path to its physical target. */
export function resolvePhysicalPath(target: string, base: string = process.cwd()): string {
  const raw = path.isAbsolute(target) ? target : `${base}${path.sep}${target}`;
  let root = path.parse(raw).root;
  let queue = splitComponents(raw.slice(root.length));
  let resolved: string[] = [];
  let symlinks = 0;

  while (queue.length > 0) {
    const part = queue.shift()!;
    if (part === "" || part === ".") continue;
    if (part === "..") {
      resolved.pop();
      continue;
    }
    resolved.push(part);
    const candidate = `${root}${resolved.join(path.sep)}`;
    let isLink = false;
    try {
      isLink = lstatSync(candidate).isSymbolicLink();
    } catch {
      isLink = false;
    }
    if (!isLink) continue;
    if (++symlinks > MAX_SYMLINKS) {
      throw new Error(`Too many symbolic links while resolving ${target}`);
    }
    let linkTarget: string;
    try {
      linkTarget = readlinkSync(candidate);
    } catch {
      continue;
    }
    resolved.pop();
    if (path.isAbsolute(linkTarget)) {
      root = path.parse(linkTarget).root;
      resolved = [];
      queue = [...splitComponents(linkTarget.slice(root.length)), ...queue];
    } else {
      queue = [...splitComponents(linkTarget), ...queue];
    }
  }
  return `${root}${resolved.join(path.sep)}`;
}
