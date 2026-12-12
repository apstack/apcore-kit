import { closeSync, constants, fchmodSync, fstatSync, fsyncSync, openSync, writeSync } from "node:fs";
import type { AuditSink } from "apcore-js";

function withAuditFile<T>(path: string, use: (fd: number) => T): T {
  const flags = constants.O_WRONLY | constants.O_CREAT | constants.O_APPEND |
    constants.O_NOFOLLOW | constants.O_NONBLOCK;
  const fd = openSync(path, flags, 0o600);
  try {
    if (!fstatSync(fd).isFile()) throw new Error("Audit destination must be a regular file");
    fchmodSync(fd, 0o600);
    return use(fd);
  } finally {
    closeSync(fd);
  }
}

/** Open the destination on startup, then acknowledge each synced JSONL record. */
export function openGovernedAuditLog(path: string): AuditSink {
  withAuditFile(path, () => undefined);
  return governedAuditLog(path);
}

export function governedAuditLog(path: string): AuditSink {
  return {
    record(entry) {
      try {
        return withAuditFile(path, (fd) => {
          const data = Buffer.from(JSON.stringify(entry) + "\n");
          if (writeSync(fd, data) !== data.length) throw new Error("Incomplete audit write");
          fsyncSync(fd);
          return { acknowledged: true, recordId: entry.auditId };
        });
      } catch {
        return { acknowledged: false, error: "Audit record could not be persisted" };
      }
    },
  };
}
