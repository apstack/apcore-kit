import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Config } from "../../src/config/index.js";
import { resolveHostAcl } from "../../src/cli/main.js";

const ACL_YAML = [
  "default_effect: deny",
  "rules:",
  "  - callers: ['@external']",
  "    targets: ['math.add']",
  "    effect: allow",
].join("\n");

describe("CLI configured-host Tier-4 ./acl discovery", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it("auto-discovers ./acl/global_acl.yaml when acl.root is undeclared", () => {
    vi.stubEnv("APCORE_ACL_ROOT", "");
    const root = mkdtempSync(join(tmpdir(), "kit-cli-tier4-"));
    try {
      mkdirSync(join(root, "acl"));
      const policy = join(root, "acl", "global_acl.yaml");
      writeFileSync(policy, ACL_YAML);
      const config = new Config({}, root);
      const [acl, source] = resolveHostAcl(undefined, false, false, config, true);
      expect(acl).not.toBeNull();
      expect(source).toBe(policy);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("stays unenforced when no ./acl policy exists", () => {
    vi.stubEnv("APCORE_ACL_ROOT", "");
    const root = mkdtempSync(join(tmpdir(), "kit-cli-tier4-none-"));
    try {
      const config = new Config({}, root);
      const [acl, source] = resolveHostAcl(undefined, false, false, config, true);
      expect(acl).toBeNull();
      expect(source).toBeNull();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("honors a programmatically set acl.root via Config.set()", () => {
    vi.stubEnv("APCORE_ACL_ROOT", "");
    const root = mkdtempSync(join(tmpdir(), "kit-cli-set-root-"));
    try {
      mkdirSync(join(root, "acl"));
      const policy = join(root, "acl", "global_acl.yaml");
      writeFileSync(policy, ACL_YAML);
      const config = new Config({}, root);
      config.set("acl.root", "./acl");
      const [acl, source] = resolveHostAcl(undefined, false, false, config, true);
      expect(acl).not.toBeNull();
      expect(source).toBe(policy);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
