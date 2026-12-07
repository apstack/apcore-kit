import * as childProcess from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DeviceAuthClient, TokenSet } from "apcore-kit/toolkit";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ConfigResolver } from "../../src/cli/config.js";
import { createCli } from "../../src/cli/main.js";
import { AuthProvider } from "../../src/cli/security/auth.js";
import { _setKeytarForTesting } from "../../src/cli/security/config-encryptor.js";
import { createDeviceAuthClient } from "../../src/cli/security/device-login.js";

vi.mock("node:child_process", { spy: true });

describe("device login", () => {
  let dir: string;
  let configPath: string;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "apcore-cli-device-test-"));
    configPath = join(dir, "apcore.yaml");
    writeFileSync(configPath, [
      "auth:",
      "  device:",
      "    client_id: test-cli",
      "    issuer: https://auth.example.test",
      "    device_authorization_endpoint: https://auth.example.test/device",
      "    token_endpoint: https://auth.example.test/token",
      "    token_storage: file",
    ].join("\n"));
    vi.stubEnv("APCORE_AUTH_API_KEY", "");
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
    _setKeytarForTesting(null);
    rmSync(dir, { recursive: true, force: true });
  });

  const tokens = new TokenSet({
    accessToken: "test-access-secret",
    tokenType: "Bearer",
    expiresAt: null,
    refreshToken: "test-refresh-secret",
    scope: [],
    obtainedAt: 0,
  });

  it.each([true, false])("prints verification instructions without printing tokens (manual=%s)", async (manual) => {
    const settings = new ConfigResolver(undefined, configPath).resolveObject("auth.device");
    const resolveObject = ConfigResolver.prototype.resolveObject;
    vi.spyOn(ConfigResolver.prototype, "resolveObject").mockImplementation(function (this: ConfigResolver, key) {
      return key === "auth.device" ? settings : resolveObject.call(this, key);
    });
    const stderr = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
    vi.spyOn(DeviceAuthClient.prototype, "login").mockImplementation(async (options) => {
      options?.onUserCode?.({
        verificationUri: "https://auth.example.test/verify",
        verificationUriComplete: null,
        userCode: "TEST-CODE",
        expiresIn: 60,
      });
      return tokens;
    });
    const browser = { once: vi.fn(), unref: vi.fn() };
    const launch = vi.spyOn(childProcess, "spawn").mockReturnValue(browser as unknown as childProcess.ChildProcess);
    const cli = await createCli();
    await cli.parseAsync(["apcli", "login", ...(manual ? ["--no-browser"] : [])], { from: "user" });
    const output = stderr.mock.calls.map(([chunk]) => String(chunk)).join("");
    expect(output).toContain("https://auth.example.test/verify");
    expect(output).toContain("TEST-CODE");
    expect(output).not.toContain("test-access-secret");
    expect(output).not.toContain("test-refresh-secret");
    if (manual) {
      expect(launch).not.toHaveBeenCalled();
    } else {
      expect(launch).toHaveBeenCalledWith(
        expect.any(String),
        expect.arrayContaining(["https://auth.example.test/verify"]),
        { detached: true, stdio: "ignore" },
      );
      expect(browser.unref).toHaveBeenCalledOnce();
    }
  });

  it("uses the device client's validated token for requests", async () => {
    const ensureValid = vi.spyOn(DeviceAuthClient.prototype, "ensureValid").mockResolvedValue(tokens);
    const provider = new AuthProvider(new ConfigResolver(undefined, configPath));
    const headers = await Promise.all([provider.authenticateRequest({}), provider.authenticateRequest({})]);
    expect(headers).toEqual([
      { Authorization: "Bearer test-access-secret" },
      { Authorization: "Bearer test-access-secret" },
    ]);
    expect(ensureValid).toHaveBeenCalledOnce();
  });

  it("rejects an unsafe verification address before polling", async () => {
    const fetch = vi.fn(async () => Response.json({
      verification_uri: "file:///path",
      user_code: "ABCD",
      device_code: "opaque",
    }));
    vi.stubGlobal("fetch", fetch);
    const client = await createDeviceAuthClient(new ConfigResolver(undefined, configPath));
    await expect(client?.login()).rejects.toThrow("unsafe device login instructions");
    expect(fetch).toHaveBeenCalledOnce();
  });

  it("stores a device credential in the configured OS keyring", async () => {
    writeFileSync(configPath, readFileSync(configPath, "utf-8").replace("    token_storage: file", ""));
    const records = new Map<string, string>();
    _setKeytarForTesting({
      getPassword: async (service: string, account: string) => records.get(`${service}:${account}`) ?? null,
      setPassword: async (service: string, account: string, record: string) => {
        records.set(`${service}:${account}`, record);
      },
      deletePassword: async (service: string, account: string) => records.delete(`${service}:${account}`),
    });
    const client = await createDeviceAuthClient(new ConfigResolver(undefined, configPath));
    if (!client) throw new Error("Expected a configured device auth client");
    await client.store.save(client.storeKey, tokens);
    expect(await client.store.load(client.storeKey)).toEqual(tokens);
    expect([...records.keys()]).toEqual([expect.stringMatching(/^apcore-cli-device-auth:[a-f0-9]{64}$/)]);
    await client.store.clear(client.storeKey);
    expect(records.size).toBe(0);
  });
});
