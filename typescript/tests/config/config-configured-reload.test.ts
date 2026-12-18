import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { Config } from "../../src/config/config.js";
import { collectUndeclaredFrameworkKeys } from "../../src/config/config-key-surface.js";
import { createApp } from "../../src/app/index.js";

describe("Config.getConfigured and declared snapshot behavior", () => {
  it("tracks env and programmatic writes without treating SDK defaults as configured", () => {
    const config = Config.load({ env: { APCORE_ACL_ROOT: "/tmp/example-acl" } });
    expect(config.getDeclared("acl.root")).toBeUndefined();
    expect(config.getConfigured("acl.root")).toBe("/tmp/example-acl");
    expect(config.getConfigured("sys_modules.usage.enabled")).toBeUndefined();
    expect(config.getConfigured("pipeline")).toBeUndefined();
    config.set("pipeline", { strategy: "custom" });
    expect(config.getConfigured("pipeline")).toEqual({ strategy: "custom" });
  });

  it("returns effective overrides while retaining the authored snapshot", async () => {
    const config = new Config({ sys_modules: { usage: { enabled: true } } });
    config.set("sys_modules.usage.enabled", false);
    expect(config.getDeclared("sys_modules.usage.enabled")).toBe(true);
    expect(config.getConfigured("sys_modules.usage.enabled")).toBe(false);
    const app = await createApp({ config, localZeroConfig: true, auditDisabled: true });
    try {
      expect(app.usageCollector).toBeNull();
    } finally {
      await app.close();
    }
  });

  it("reload refreshes declared and configured views for added and removed keys", () => {
    const root = mkdtempSync(join(tmpdir(), "kit-config-declared-reload-"));
    const file = join(root, "apcore.yaml");
    try {
      writeFileSync(file, 'version: "1.0.0"\nacl:\n  root: ./first-acl\n', "utf8");
      const config = Config.load(file);
      expect(config.getDeclared("acl.root")).toBe("./first-acl");
      expect(config.getConfigured("acl.root")).toBe("./first-acl");

      writeFileSync(file, 'version: "1.0.0"\n', "utf8");
      config.reload();
      expect(config.get("acl.root")).toBe("./acl");
      expect(config.getDeclared("acl.root")).toBeUndefined();
      expect(config.getConfigured("acl.root")).toBeUndefined();

      writeFileSync(file, 'version: "1.0.0"\nmiddleware: []\n', "utf8");
      config.reload();
      expect(config.getDeclared("middleware")).toEqual([]);
      expect(config.getConfigured("middleware")).toEqual([]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("reload dropping a deleted acl.root lets createApp start without the stale root error", async () => {
    const root = mkdtempSync(join(tmpdir(), "kit-config-declared-reload-app-"));
    const file = join(root, "apcore.yaml");
    try {
      writeFileSync(file, `version: "1.0.0"\nacl:\n  root: ${join(root, "missing-acl")}\n`, "utf8");
      const config = Config.load(file);
      await expect(
        createApp({ config, localZeroConfig: true, auditDisabled: true, registerSysModules: false }),
      ).rejects.toMatchObject({ code: "CONFIG_INVALID" });

      writeFileSync(file, 'version: "1.0.0"\n', "utf8");
      config.reload();
      const app = await createApp({
        config,
        localZeroConfig: true,
        auditDisabled: true,
        registerSysModules: false,
      });
      expect(app.authorizer).toBeNull();
      await app.close();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("strict mode uses the canonical key-surface walker", () => {
    const framework = { acl: { root: "./acl", bogus: true }, version: "1.0.0" };
    expect(collectUndeclaredFrameworkKeys(framework)).toEqual(["acl.bogus"]);

    const root = mkdtempSync(join(tmpdir(), "kit-config-strict-walker-"));
    const file = join(root, "apcore.yaml");
    try {
      writeFileSync(
        file,
        'version: "1.0.0"\n_config:\n  strict: true\nacl:\n  root: ./acl\n  bogus: true\n',
        "utf8",
      );
      expect(() => Config.load(file)).toThrow("Unknown key 'acl.bogus'");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
