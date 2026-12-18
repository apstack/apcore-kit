import { execFile, execFileSync, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { describe, expect, it } from "vitest";

const consumer = process.env.APCORE_NPM_CONSUMER ?? "";
const run = promisify(execFile);
const imports = `
  import { BindingParser } from "apcore-kit";
  import { OpenAPIScanner } from "apcore-kit/toolkit";
  import { createScannedModule } from "apcore-kit/toolkit/browser";
  import { asyncServe as mcpServe } from "apcore-kit/mcp";
  import { asyncServe as a2aServe } from "apcore-kit/a2a";
  import { createCli } from "apcore-kit/cli";
  import { createCli as createEmbeddedCli } from "apcore-kit/cli/embedded";
  export const entries = [BindingParser, OpenAPIScanner, createScannedModule, mcpServe, a2aServe, createCli, createEmbeddedCli];
`;

describe.skipIf(!consumer)("installed npm consumer", () => {
  it("projects and dispatches embedded commands with host packages blocked", async () => {
    const directory = mkdtempSync(join(consumer, "embedded-cli-"));
    try {
      writeFileSync(join(directory, "apcore.yaml"), "cli:\n  stdin_buffer_limit: 1\n");
      const loader = `export async function resolve(specifier, context, next) {
        if (specifier === "js-yaml") throw Error("Embedded CLI resolved js-yaml");
        const resolved = await next(specifier, context);
        const hostLayers = ["config", "toolkit", "ops"];
        if (hostLayers.some(name => resolved.url.includes("/apcore-kit/dist/" + name + "/"))) {
          throw Error("Embedded CLI resolved a host module: " + resolved.url);
        }
        return resolved;
      }`;
      const source = `
        import { register } from "node:module";
        register("data:text/javascript," + encodeURIComponent(${JSON.stringify(loader)}));
        const { AllowAllAuthorizer, Executor, Registry } = await import("apcore-js");
        const { createCli } = await import("apcore-kit/cli/embedded");
        const registry = new Registry();
        registry.register("fixture.echo", {
          description: "Echo the input",
          inputSchema: { type: "object", properties: { value: { type: "integer" } } },
          outputSchema: { type: "object" },
          execute: (input) => input,
        });
        const executor = new Executor({
          registry,
          governed: true,
          authorizer: new AllowAllAuthorizer(),
          auditFailurePolicy: "fail_open",
          auditSink: { record: (entry) => ({ acknowledged: entry.phase === "intent" }) },
        });
        await createCli({ registry, executor, apcli: true }).parseAsync(process.argv.slice(1), { from: "user" });
      `;
      for (const path of [["fixture", "echo"], ["apcli", "exec", "fixture.echo"]]) {
        const child = spawnSync(process.execPath, ["--input-type=module", "-e", source, "--", ...path, "--input", "-", "--format", "json"], {
          cwd: directory,
          env: { ...process.env, APCORE_CLI_STDIN_BUFFER_LIMIT: "1" },
          input: '{"value":42}',
          encoding: "utf8",
        });
        expect(child.status, child.stderr).toBe(0);
        expect(JSON.parse(child.stdout)).toEqual({ value: 42 });
        const diagnostic = child.stderr.split(/\r?\n/).find((line) => line.startsWith('{"audit_diagnostic"'));
        expect(diagnostic, child.stderr).toBeDefined();
        expect(JSON.parse(diagnostic!).audit_diagnostic).toMatchObject({
          audit_status: "dropped_fail_open", executed: true, attempt_id: expect.any(String),
        });
      }
      const { stdout } = await run(process.execPath, ["--input-type=module", "-e", source, "--", "apcli", "list", "--format", "markdown"], { cwd: directory });
      expect(stdout).toContain("fixture.echo");
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it("names the missing peer and install command for the embedded CLI", async () => {
    const script = `
      import assert from "node:assert/strict";
      import { register } from "node:module";
      const loader = ${JSON.stringify(`export async function resolve(specifier, context, next) {
        if (specifier === "commander") {
          const error = new Error("Cannot find package 'commander' imported from the CLI");
          error.code = "ERR_MODULE_NOT_FOUND";
          throw error;
        }
        return next(specifier, context);
      }`)};
      register("data:text/javascript," + encodeURIComponent(loader));
      await assert.rejects(import("apcore-kit/cli/embedded"), {
        message: /apcore-kit\\/cli\\/embedded requires 'commander'.*npm install commander/,
      });
    `;
    await run(process.execPath, ["--input-type=module", "-e", script], { cwd: consumer });
  });

  it("exposes the public entries and all three command binaries", () => {
    execFileSync(process.execPath, ["--input-type=module", "-e", imports + `
      if (!entries.every(api => typeof api === "function")) process.exitCode = 1;
    `], { cwd: consumer });

    const installed = join(consumer, "node_modules", "apcore-kit");
    const manifest = JSON.parse(readFileSync(join(installed, "package.json"), "utf8")) as { bin: Record<string, string> };
    for (const command of ["apcore-mcp", "apcore-a2a", "apcore-cli"]) {
      const entry = join(installed, manifest.bin[command]);
      expect(execFileSync(process.execPath, [entry, "--help"], { encoding: "utf-8" })).toMatch(/usage:/i);
    }
  });

  it("loads a handler from a native absolute path", () => {
    const directory = mkdtempSync(join(consumer, "handler-test-"));
    try {
      const source = join(directory, "fixture # handler.mjs");
      writeFileSync(source, "export const handler = () => 42;\n");
      execFileSync(process.execPath, ["--input-type=module", "-e", `
        import assert from 'node:assert/strict';
        import { resolveTarget } from 'apcore-kit/toolkit';
        const handler = await resolveTarget(process.argv[1] + ':handler');
        assert.equal(handler(), 42);
      `, source], { cwd: consumer });
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it("resolves the packaged declarations in a strict NodeNext consumer", { timeout: 30_000 }, () => {
    const directory = mkdtempSync(join(consumer, "typescript-test-"));
    const compiler = fileURLToPath(new URL("../node_modules/typescript/bin/tsc", import.meta.url));
    try {
      const source = join(directory, "consumer.mts");
      writeFileSync(source, imports);
      execFileSync(process.execPath, [compiler, "--strict", "--noEmit", "--module", "NodeNext", "--target", "ES2022", source], {
        cwd: consumer,
        stdio: "inherit",
      });
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it("embeds the canonical A2A Explorer", () => {
    const installed = join(consumer, "node_modules", "apcore-kit", "dist", "a2a", "explorer", "index.html");
    const canonical = new URL("../../assets/a2a/explorer/index.html", import.meta.url);
    expect(readFileSync(installed)).toEqual(readFileSync(canonical));
  });

  it("requires an explicit credential-store choice when keytar is absent", { timeout: 20_000 }, async () => {
    expect(existsSync(join(consumer, "node_modules", "keytar"))).toBe(false);

    const directory = mkdtempSync(join(consumer, "credential-test-"));
    const cli = join(consumer, "node_modules", "apcore-kit", "dist", "cli", "bin.js");
    const requested: string[] = [];
    const provider = createServer((request, response) => {
      requested.push(request.url ?? "");
      const location = provider.address();
      if (location === null || typeof location === "string") throw new Error("Expected a TCP address");
      const body = request.url === "/device" ? {
        device_code: "fixture-device",
        user_code: "FIXTURE",
        verification_uri: `http://127.0.0.1:${location.port}/verify`,
        expires_in: 60,
        interval: 1,
      } : {
        access_token: "fixture-token",
        token_type: "Bearer",
        expires_in: 60,
      };
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(body));
    });
    try {
      provider.listen(0, "127.0.0.1");
      await once(provider, "listening");
      const address = provider.address();
      if (address === null || typeof address === "string") throw new Error("Expected a TCP address");
      const base = `http://127.0.0.1:${address.port}`;
      const config = `auth:
  device:
    client_id: fixture
    device_authorization_endpoint: ${base}/device
    token_endpoint: ${base}/token
`;
      const configFile = join(directory, "apcore.yaml");
      const login = () => run(process.execPath, [cli, "apcli", "login", "--no-browser"], {
        cwd: directory,
        env: { ...process.env, HOME: directory, USERPROFILE: directory, XDG_CONFIG_HOME: directory, APPDATA: directory },
        timeout: 10_000,
      });

      writeFileSync(configFile, config);
      await expect(login()).rejects.toMatchObject({
        stderr: expect.stringMatching(/npm install keytar.*auth\.device\.token_storage/),
      });
      expect(requested).toEqual([]);

      writeFileSync(configFile, config + "    token_storage: file\n");
      await expect(login()).resolves.toMatchObject({ stderr: expect.stringContaining("Signed in.") });
      expect(requested).toEqual(["/device", "/token"]);
    } finally {
      provider.close();
      rmSync(directory, { recursive: true, force: true });
    }
  });
});
