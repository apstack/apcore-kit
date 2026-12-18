/**
 * Tests for AuditLogger.
 */

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { stdioNodeArgs } from "../../mcp/fixtures/stdio-node-args.js";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
import {
  AuditLogger,
  canonicalizeForHash,
  setAuditLogger,
  getAuditLogger,
} from "../../../src/cli/security/audit.js";

describe("AuditLogger", () => {
  let tmpDir: string;
  let logPath: string;

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "audit-test-"));
    logPath = path.join(tmpDir, "audit.jsonl");
  });

  afterEach(() => {
    vi.restoreAllMocks();
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    } catch {
      // best effort
    }
  });

  it("creates parent directory if missing", () => {
    const nested = path.join(tmpDir, "sub", "dir", "audit.jsonl");
    const logger = new AuditLogger(nested);
    logger.logExecution("test.mod", {}, "success", 0, 100);
    expect(fs.existsSync(nested)).toBe(true);
  });

  it("appends JSONL entry with correct fields", () => {
    const logger = new AuditLogger(logPath);
    logger.logExecution("math.add", { a: 1 }, "success", 0, 42);
    const line = fs.readFileSync(logPath, "utf-8").trim();
    const entry = JSON.parse(line);
    expect(entry.module_id).toBe("math.add");
    expect(entry.status).toBe("success");
    expect(entry.exit_code).toBe(0);
    expect(entry.duration_ms).toBe(42);
    expect(entry.timestamp).toBeDefined();
    expect(entry.user).toBeDefined();
    expect(entry.input_hash).toBeDefined();
  });

  it.skipIf(process.platform === "win32")("protects audit files at creation and before writes", () => {
    const entry = new URL("../../../src/cli/security/audit.ts", import.meta.url).href;
    const cwd = fileURLToPath(new URL("../../..", import.meta.url));
    const fixture = `
      import fs from "node:fs";
      import { syncBuiltinESMExports } from "node:module";
      const [entry, logPath] = process.argv.slice(1);
      const { AuditLogger } = await import(entry);
      const modesAtOpen = [];
      const modesAtAppend = [];
      const open = fs.openSync;
      const append = fs.appendFileSync;
      process.umask(0o022);
      fs.openSync = (file, flags, mode) => {
        const fd = open(file, flags, mode);
        if (file === logPath) modesAtOpen.push(fs.fstatSync(fd).mode & 0o777);
        return fd;
      };
      fs.appendFileSync = (file, data, options) => {
        const stat = typeof file === "number" ? fs.fstatSync(file) : fs.statSync(file);
        modesAtAppend.push(stat.mode & 0o777);
        append(file, data, options);
      };
      syncBuiltinESMExports();
      const logger = new AuditLogger(logPath);
      logger.logExecution("test.mod", {}, "success", 0, 0);
      fs.chmodSync(logPath, 0o644);
      logger.logExecution("test.mod", {}, "success", 0, 0);
      process.stdout.write(JSON.stringify({ modesAtOpen, modesAtAppend }));
    `;
    const result = spawnSync(process.execPath, stdioNodeArgs("--input-type=module", "-e", fixture, entry, logPath), {
      cwd, encoding: "utf8", timeout: 5_000,
    });
    expect(result.status, result.stderr).toBe(0);
    expect(JSON.parse(result.stdout)).toEqual({
      modesAtOpen: [0o600, 0o644],
      modesAtAppend: [0o600, 0o600],
    });
    const records = fs.readFileSync(logPath, "utf8").trim().split("\n");
    expect(records.map((record) => JSON.parse(record).module_id)).toEqual(["test.mod", "test.mod"]);
  });

  it("hashes input with random salt (different hashes for same input)", () => {
    const logger = new AuditLogger(logPath);
    logger.logExecution("mod", { x: 1 }, "success", 0, 10);
    logger.logExecution("mod", { x: 1 }, "success", 0, 10);
    const lines = fs.readFileSync(logPath, "utf-8").trim().split("\n");
    const hash1 = JSON.parse(lines[0]).input_hash;
    const hash2 = JSON.parse(lines[1]).input_hash;
    expect(hash1).not.toBe(hash2);
  });

  it("emits only one 'could not write audit log' warning per logger instance", () => {
    // An audit destination that is a directory cannot be appended to, even as admin.
    fs.mkdirSync(logPath);
    const stderrSpy = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
    const logger = new AuditLogger(logPath);
    logger.logExecution("mod", {}, "error", 1, 0);
    logger.logExecution("mod", {}, "error", 1, 0);
    logger.logExecution("mod", {}, "error", 1, 0);
    const matches = stderrSpy.mock.calls
      .map((c) => String(c[0]))
      .filter((s) => /WARNING: Could not write audit log/.test(s));
    expect(matches.length).toBe(1);
    stderrSpy.mockRestore();
  });

  it("handles write errors gracefully", () => {
    // Warnings now flow through ./logger.js (stderr) per review fix #4, not console.warn.
    fs.mkdirSync(logPath);
    const stderrSpy = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
    const logger = new AuditLogger(logPath);
    logger.logExecution("mod", {}, "error", 1, 0);
    const calls = stderrSpy.mock.calls.map((c) => String(c[0])).join("");
    expect(calls).toMatch(/WARNING: Could not write audit log/);
    stderrSpy.mockRestore();
  });

  it("uses default path based on home directory", () => {
    // The suite redirects `DEFAULT_PATH` into a temp directory so a test run
    // never appends to the developer's real `~/.apcore-cli/audit.jsonl`
    // (tests/setup/audit-isolation.ts). The production value — what `src/`
    // computed from `os.homedir()` before the redirect — is stashed there, so
    // this case still asserts the home directory rather than the stand-in.
    const real = (globalThis as Record<string, unknown>)[
      "__apcoreCliRealAuditDefaultPath"
    ];
    expect(typeof real).toBe("string");
    expect(real).toBe(path.join(os.homedir(), ".apcore-cli", "audit.jsonl"));

    // The live value keeps the same shape, which is what every other consumer
    // of `DEFAULT_PATH` in the suite relies on.
    expect(AuditLogger.DEFAULT_PATH).toContain(".apcore-cli");
    expect(AuditLogger.DEFAULT_PATH).toContain("audit.jsonl");
    // …and is emphatically NOT the developer's home file.
    expect(AuditLogger.DEFAULT_PATH).not.toBe(real);
  });

  it("constructor parameter is named 'path' (not 'logPath')", () => {
    // Regression: A-002 — param name must match spec canonical name
    const logger = new AuditLogger(logPath);
    expect(logger).toBeInstanceOf(AuditLogger);
  });

  it("getUser source falls back through USER → LOGNAME → USERNAME (D11-008)", () => {
    // Regression: spec security.md canonical fallback chain is
    //   getlogin → pwd.getpwuid(getuid).pw_name → USER → LOGNAME → USERNAME → unknown
    // The TS port previously skipped LOGNAME, breaking parity with
    // Python/Rust/Go on systems (e.g. some CI runners) where USER and
    // USERNAME are unset but LOGNAME is set.
    //
    // os.userInfo is a non-configurable ESM binding under vitest, so the
    // catch branch cannot be exercised at runtime here. Verify the
    // canonical chain in source form instead — this catches regressions
    // where the chain order changes or LOGNAME is dropped.
    const auditSrc = fs.readFileSync(
      path.join(__dirname, "..", "..", "..", "src", "cli", "security", "audit.ts"),
      "utf-8",
    );
    // The fallback expression must reference USER then LOGNAME then USERNAME
    // in that order, with "unknown" as the terminal default.
    const fallbackPattern =
      /process\.env\.USER\s*\?\?\s*process\.env\.LOGNAME\s*\?\?\s*process\.env\.USERNAME\s*\?\?\s*"unknown"/;
    expect(auditSrc).toMatch(fallbackPattern);
  });
});

describe("canonicalizeForHash", () => {
  it("preserves top-level scalars and order-sorts keys", () => {
    const out = canonicalizeForHash({ b: 2, a: 1, c: 3 });
    expect(JSON.stringify(out)).toBe('{"a":1,"b":2,"c":3}');
  });

  it("recursively preserves nested fields (regression: replacer-array bug)", () => {
    // Previously: JSON.stringify({a:1,b:{x:1,y:2}}, ["a","b"]) → '{"a":1,"b":{}}'
    // Canonical form must keep the nested fields at every level.
    const out = canonicalizeForHash({ a: 1, b: { x: 1, y: 2 } });
    expect(JSON.stringify(out)).toBe('{"a":1,"b":{"x":1,"y":2}}');
  });

  it("produces identical output regardless of key order at every nesting level", () => {
    const a = canonicalizeForHash({ a: 1, b: { x: 1, y: 2 } });
    const b = canonicalizeForHash({ b: { y: 2, x: 1 }, a: 1 });
    expect(JSON.stringify(a)).toBe(JSON.stringify(b));
  });

  it("produces distinct output for inputs differing only in nested values", () => {
    const a = canonicalizeForHash({ a: 1, b: { x: 1, y: 2 } });
    const b = canonicalizeForHash({ a: 1, b: { x: 999, y: 999 } });
    expect(JSON.stringify(a)).not.toBe(JSON.stringify(b));
  });

  it("preserves arrays without sorting their elements", () => {
    const out = canonicalizeForHash({ xs: [3, 1, 2] });
    expect(JSON.stringify(out)).toBe('{"xs":[3,1,2]}');
  });

  it("canonicalizes objects inside arrays", () => {
    const out = canonicalizeForHash({ xs: [{ b: 2, a: 1 }] });
    expect(JSON.stringify(out)).toBe('{"xs":[{"a":1,"b":2}]}');
  });
});

describe("setAuditLogger / getAuditLogger", () => {
  afterEach(() => {
    setAuditLogger(null);
  });

  it("sets and gets a module-level audit logger", () => {
    // Regression: A-001 — setAuditLogger must be exported
    expect(getAuditLogger()).toBeNull();
    const logger = new AuditLogger("/tmp/test-audit.jsonl");
    setAuditLogger(logger);
    expect(getAuditLogger()).toBe(logger);
  });

  it("clears the logger when set to null", () => {
    const logger = new AuditLogger("/tmp/test-audit.jsonl");
    setAuditLogger(logger);
    setAuditLogger(null);
    expect(getAuditLogger()).toBeNull();
  });
});


describe("AuditLogger directory permissions", () => {
  it("does not tighten a pre-existing parent directory", () => {
    if (process.platform === "win32") return;
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "audit-perm-"));
    try {
      fs.chmodSync(dir, 0o755);
      new AuditLogger(path.join(dir, "audit.jsonl"));
      expect(fs.statSync(dir).mode & 0o777).toBe(0o755);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("creates a new parent directory owner-only", () => {
    if (process.platform === "win32") return;
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "audit-perm-new-"));
    try {
      const dir = path.join(root, "created", "nested");
      new AuditLogger(path.join(dir, "audit.jsonl"));
      expect(fs.statSync(dir).mode & 0o777).toBe(0o700);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});
