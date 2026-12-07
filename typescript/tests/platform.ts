import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, win32 } from "node:path";

// Shared conformance fixtures use POSIX absolute paths. Give them a drive on
// Windows without changing URLs or relative inputs.
export function nativeFixtureLocation(location: string): string {
  return process.platform === "win32" && location.startsWith("/")
    ? win32.normalize(`C:${location}`)
    : location;
}

export function canCreateSymlinks(): boolean {
  const directory = mkdtempSync(join(tmpdir(), "kit-symlink-probe-"));
  try {
    const target = join(directory, "target.txt");
    writeFileSync(target, "");
    symlinkSync(target, join(directory, "link.txt"), "file");
    return true;
  } catch (error) {
    if (process.platform === "win32" && ["EPERM", "EACCES"].includes((error as NodeJS.ErrnoException).code ?? "")) {
      return false;
    }
    throw error;
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}
