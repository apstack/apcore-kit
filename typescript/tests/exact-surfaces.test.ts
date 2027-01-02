import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import * as core from "apcore-js";
import { addStructuredOutput, validateMcpObject } from "../src/mcp/server/structured-output.js";
import { buildModuleCommand } from "../src/cli/program.js";

import { resolveRefs } from "../src/cli/ref-resolver.js";
import { mapType, schemaToCliOptions } from "../src/cli/schema-parser.js";
import { reconvertEnumValues } from "../src/cli/program.js";
import { InvalidCliInputError } from "../src/cli/errors.js";
import { prepare } from "../src/schema/prepare.js";
import { UnsupportedSchemaError } from "../src/schema/diagnostics.js";
import { ArtifactError, format, hash, verifyArtifacts } from "../src/schema/artifacts.js";
import { verifyExactNumbersRuntime } from "../src/toolkit/exact-probe.js";
import { AgentCardBuilder } from "../src/a2a/adapters/agent-card.js";
import { SkillMapper } from "../src/a2a/adapters/skill-mapper.js";
import { AsyncTaskManager } from "../src/runtime/async-task.js";
import { ManagedReloader } from "../src/runtime/reloader.js";
import { AsyncTaskBridge } from "../src/mcp/server/async-task-bridge.js";
import { MCPServerFactory } from "../src/mcp/server/factory.js";
import { ExecutionRouter } from "../src/mcp/server/router.js";
import { PartConverter } from "../src/a2a/adapters/parts.js";

describe("Batch A + exact-numbers/v1 Kit surfaces (TypeScript)", () => {
  it("resolves nested $defs (V090) and RFC 6901 escaped pointers (B05)", () => {
    const v090 = {
      type: "object",
      properties: {
        value: {
          type: "object",
          $defs: {
            item: {
              type: ["null", "string"],
              format: "decimal",
              "x-apcore-exact": { version: 1, precision: 5, scale: 2, scaleMode: "fixed" },
            },
          },
          properties: {
            prices: {
              type: "array",
              items: { $ref: "#/properties/value/$defs/item" },
            },
          },
        },
      },
    };
    const resolved = resolveRefs(v090, 32, "v090") as Record<string, any>;
    expect(resolved.properties.value.properties.prices.items.type).toEqual(["null", "string"]);
    expect(resolved.properties.value.properties.prices.items["x-apcore-exact"].scale).toBe(2);

    const b05 = {
      type: "object",
      $defs: {
        "a/b~c": {
          type: "string",
          format: "decimal",
          "x-apcore-exact": { version: 1, precision: 5, scale: 2, scaleMode: "fixed" },
        },
      },
      properties: {
        value: { $ref: "#/$defs/a~1b~0c" },
      },
    };
    const resolvedEsc = resolveRefs(b05, 32, "b05") as Record<string, any>;
    expect(resolvedEsc.properties.value.format).toBe("decimal");
  });

  it("maps nullable scalar types identically in both orders (Batch A)", () => {
    expect(mapType("a", { type: ["integer", "null"] })).toBe("int");
    expect(mapType("b", { type: ["null", "integer"] })).toBe("int");
    expect(mapType("c", { type: ["number", "null"] })).toBe("float");
    expect(mapType("d", { type: ["null", "number"] })).toBe("float");
    expect(mapType("e", { type: ["string", "null"] })).toBe("string");
    expect(mapType("f", { type: ["null", "string"] })).toBe("string");
  });

  it("reconvertEnumValues is source-aware, preserves 1e21 and [1], and rejects ambiguous [1, '1']", () => {
    const schema = {
      type: "object",
      properties: {
        code: { type: "integer", enum: [1, 2] },
        mixed: { enum: [1, "1"] },
        big: { enum: [1, 1e21] },
      },
    };
    const options = schemaToCliOptions(schema);

    expect(reconvertEnumValues({ code: "1" }, options).code).toBe(1);
    expect(reconvertEnumValues({ code: [1] }, options).code).toEqual([1]);
    expect(reconvertEnumValues({ big: String(1e21) }, options).big).toBe(1e21);
    expect(() => reconvertEnumValues({ mixed: "1" }, options)).toThrow(InvalidCliInputError);
  });

  it("TS Schema Compiler prepare() rejects x-apcore-exact instead of silently dropping it (C1/C2)", () => {
    const exactSchema = {
      type: "object",
      properties: {
        value: {
          type: "string",
          format: "decimal",
          "x-apcore-exact": { version: 1, precision: 5, scale: 2, scaleMode: "fixed", maximum: "9.99" },
        },
      },
      required: ["value"],
    };
    expect(() => prepare(exactSchema)).toThrow(UnsupportedSchemaError);
  });

  it("verifyArtifacts rejects kit-preflight-1 artifact containing x-apcore-exact (AC-007)", () => {
    const exactSchema = {
      type: "object",
      properties: {
        value: {
          type: "string",
          format: "decimal",
          "x-apcore-exact": { version: 1, precision: 5, scale: 2, scaleMode: "fixed" },
        },
      },
    };
    const schemas = { "exact.money": exactSchema };
    const schemasJson = JSON.stringify(schemas);
    const validatorsMjs = "export const validate = () => true;\n";
    const validatorsDts = "export declare const validate: () => boolean;\n";
    const notices = "Third party notices\n";
    const manifest = {
      ...format,
      compiler: { core: "0.35.0", ajv: "8.17.1", esbuild: "0.28.2" },
      split: "single" as const,
      minify: false,
      strict: false,
      poolBounds: false,
      linkResources: false,
      templates: 1,
      async: false,
      entries: [
        { id: "exact.money", digest: hash(JSON.stringify(exactSchema)), dependencies: [] },
      ],
      chunks: [
        { name: "validators", file: "validators.mjs", imports: [], ids: ["exact.money"] },
      ],
      files: {
        "validators.mjs": hash(validatorsMjs),
        "validators.d.mts": hash(validatorsDts),
        "schemas.json": hash(schemasJson),
        "THIRD_PARTY_NOTICES.txt": hash(notices),
      },
    };
    const files = {
      "manifest.json": JSON.stringify(manifest),
      "validators.mjs": validatorsMjs,
      "validators.d.mts": validatorsDts,
      "schemas.json": schemasJson,
      "THIRD_PARTY_NOTICES.txt": notices,
    };
    expect(() => verifyArtifacts(files)).toThrow(ArtifactError);
    try {
      verifyArtifacts(files);
    } catch (err) {
      expect((err as ArtifactError).code).toBe("INCOMPATIBLE_ARTIFACT");
    }
  });

  const candidateCore = core as Record<string, any>;
  const supported = candidateCore.hasCapability?.("exact-numbers/v1") === true;
  const money = {
    type: "string", format: "decimal",
    "x-apcore-exact": { version: 1, precision: 5, scale: 2, scaleMode: "fixed", maximum: "9.99" },
  };

  it("uses immutable pointer targets in either property order", () => {
    const source = { anyOf: [money, { type: "null" }] };
    const value = { $ref: "#/properties/source/anyOf/0" };
    for (const properties of [{ source, value }, { value, source }]) {
      const resolved = resolveRefs({ type: "object", properties }) as Record<string, any>;
      expect(resolved.properties.value).toEqual(money);
      expect(properties.source.anyOf[0]).toEqual(money);
    }
  });

  it("rejects lossy null overrides and preserves prototype names in enums", () => {
    const options = schemaToCliOptions({ type: "object", properties: {
      value: { enum: [null, "1.00", "constructor", "__proto__", "toString"] },
    } });
    expect(() => reconvertEnumValues({ value: "null" }, options)).toThrow(InvalidCliInputError);
    for (const value of ["constructor", "__proto__", "toString"]) {
      expect(reconvertEnumValues({ value }, options)).toEqual({ value });
    }
  });

  it("rejects exact assertions inside contentSchema but ignores instance data", () => {
    expect(() => prepare({ type: "string", contentSchema: money })).toThrow(UnsupportedSchemaError);
    expect(() => prepare({ type: "object", default: money })).not.toThrow();
  });

  it("preserves exact keyword semantics in structured output", () => {
    const schema = { type: "object", properties: { value: { oneOf: [money, { const: "unknown" }] } } };
    if (!supported) {
      expect(() => validateMcpObject(schema, { value: "1.00" })).toThrow(/exact-numbers\/v1/);
      return;
    }
    expect(validateMcpObject(schema, { value: "unknown" })).toBe(true);
    expect(validateMcpObject(schema, { value: "9.99" })).toBe(true);
    expect(validateMcpObject(schema, { value: "10.00" })).toBe(false);
    const text = JSON.stringify({ value: "unknown" });
    const content = [{ type: "text" as const, text }];
    const result = addStructuredOutput({ content }, {
      name: "ledger.echo", inputSchema: { type: "object" }, outputSchema: { ...schema, type: "object" },
    });
    expect(result.isError).not.toBe(true);
    expect(result.content).toEqual(content);
    expect(result.structuredContent).toEqual({ value: "unknown" });
  });

  it("enforces the installed Core capability on CLI and MCP dispatch", async () => {
    const registry = new candidateCore.Registry();
    const executor = new candidateCore.Executor({
      registry, authorizer: new candidateCore.AllowAllAuthorizer(), auditSink: new candidateCore.InMemoryAuditSink(),
    });
    let calls = 0;
    for (const key of ["inputSchema", "outputSchema"]) {
      const name = "ledger." + key.toLowerCase();
      registry.register(name, {
        inputSchema: { type: "object" }, outputSchema: { type: "object" }, description: "Echo",
        [key]: { type: "object", properties: { value: money } },
        execute(data: unknown) { calls++; return data; },
      });
      const build = () => buildModuleCommand(registry.getDefinition(name), executor);
      if (supported) expect(build).not.toThrow();
      else expect(build).toThrow(/exact-numbers\/v1/);
      const [, failed] = await new ExecutionRouter(executor).handleCall(name, { value: "1.00" });
      expect(failed).toBe(!supported);
      const preflight = await new ExecutionRouter(executor).validateTool(name, { value: "1.00" });
      expect(preflight.valid).toBe(supported);
      const bridge = new AsyncTaskBridge(new AsyncTaskManager(executor), { executor });
      const preview = bridge.handleMetaTool("__apcore_module_preview", {
        module_id: name, arguments: { value: "1.00" },
      });
      if (supported) await expect(preview).resolves.toMatchObject({ valid: true });
      else await expect(preview).rejects.toThrow(/exact-numbers/);
    }
    expect(calls).toBe(supported ? 2 : 0);
    const plain = {
      inputSchema: { type: "object" }, outputSchema: { type: "object" }, description: "Echo",
      execute(data: unknown) { return data; },
    };
    registry.register("ledger.plain", plain);
    const tools = new MCPServerFactory().buildTools(registry);
    expect(tools).toHaveLength(supported ? 3 : 1);
    const card = new AgentCardBuilder(new SkillMapper()).build(registry, {
      name: "Ledger", description: "Echo", version: "1.0.0", url: "https://example.test", capabilities: {},
    });
    expect(card.skills).toHaveLength(supported ? 3 : 1);
    const replacement = { ...plain, outputSchema: { type: "object", properties: { value: money } } };
    const result = await new ManagedReloader(registry, () => replacement).reload("ledger.plain");
    expect(result.outcome).toBe(supported ? "reloaded" : "aborted");
    expect(registry.get("ledger.plain")).toBe(supported ? replacement : plain);
    const [, failed] = await new ExecutionRouter(executor).handleCall("ledger.plain", { value: "1.00" });
    expect(failed).toBe(false);
  });

  it("probes the installed runtime and exercises MCP/A2A with capable Core", async () => {
    if (!supported) {
      expect(() => verifyExactNumbersRuntime()).toThrow(/exact-numbers\/v1/);
      return;
    }
    verifyExactNumbersRuntime();
    const ledgerSchema = {
      type: "object",
      additionalProperties: false,
      required: ["asset", "units", "price"],
      properties: {
        asset: { type: "string", const: "ASSET-A" },
        units: {
          type: "string",
          format: "bigint",
          "x-apcore-exact": {
            version: 1,
            precision: 78,
            minimum: "0",
            maximum: "115792089237316195423570985008687907853269984665640564039457584007913129639935",
          },
        },
        price: {
          type: "string",
          format: "decimal",
          "x-apcore-exact": {
            version: 1,
            precision: 38,
            scale: 18,
            scaleMode: "fixed",
            minimum: "0.000000000000000000",
          },
        },
      },
    };
    const registry = new candidateCore.Registry();
    let calls = 0;
    registry.register("ledger.inspect", {
      inputSchema: ledgerSchema,
      outputSchema: ledgerSchema,
      description: "Ledger echo",
      execute(inputs: Record<string, unknown>) {
        calls += 1;
        return inputs;
      },
    });
    const executor = new candidateCore.Executor({
      registry,
      authorizer: new candidateCore.AllowAllAuthorizer(),
      auditSink: new candidateCore.InMemoryAuditSink(),
    });
    const validPayload = {
      asset: "ASSET-A",
      units: "9007199254740993",
      price: "0.000000000000000001",
    };

    // MCP ExecutionRouter with validateInputs true & false
    for (const validateInputs of [true, false]) {
      const router = new ExecutionRouter(executor, { validateInputs });
      const [content, isError] = await router.handleCall("ledger.inspect", validPayload);
      expect(isError).toBe(false);
      expect(JSON.parse(content[0]!.text)).toEqual(validPayload);

      const before = calls;
      const [, isErrorBad] = await router.handleCall("ledger.inspect", { ...validPayload, units: 123 });
      expect(isErrorBad).toBe(true);
      expect(calls).toBe(before);
    }

    // A2A PartConverter (TextPart & DataPart) -> candidate Core Executor
    const converter = new PartConverter();
    const desc = registry.getDefinition("ledger.inspect");
    const ctx = candidateCore.Context.create({ id: "agent", type: "agent", roles: ["admin"] });

    const fromText = converter.partsToInput(
      [{ content: { $case: "text", value: JSON.stringify(validPayload) } } as any],
      desc,
    ) as Record<string, unknown>;
    expect(fromText).toEqual(validPayload);
    expect(await executor.call("ledger.inspect", fromText, ctx)).toEqual(validPayload);

    const fromData = converter.partsToInput(
      [{ content: { $case: "data", value: validPayload } } as any],
      desc,
    ) as Record<string, unknown>;
    expect(fromData).toEqual(validPayload);
    expect(await executor.call("ledger.inspect", fromData, ctx)).toEqual(validPayload);
  });

  it("review fixes: E016 property named x-apcore-exact allowed in kit-preflight-1 & broken #/ ref rejected", () => {
    // E016: ordinary property named "x-apcore-exact" must NOT trigger INCOMPATIBLE_ARTIFACT
    const e016Schema = {
      type: "object",
      properties: { "x-apcore-exact": { type: "string" } },
    };
    const schemas = { "demo.e016": e016Schema };
    const schemasJson = JSON.stringify(schemas);
    const validatorsMjs = "export const validate = () => true;\n";
    const validatorsDts = "export declare const validate: () => boolean;\n";
    const notices = "Third party notices\n";
    const manifest = {
      ...format,
      compiler: { core: "0.35.0", ajv: "8.17.1", esbuild: "0.28.2" },
      split: "single" as const,
      minify: false,
      strict: false,
      poolBounds: false,
      linkResources: false,
      templates: 1,
      async: false,
      entries: [{ id: "demo.e016", digest: hash(JSON.stringify(e016Schema)), dependencies: [] }],
      chunks: [{ name: "validators", file: "validators.mjs", imports: [], ids: ["demo.e016"] }],
      files: {
        "validators.mjs": hash(validatorsMjs),
        "validators.d.mts": hash(validatorsDts),
        "schemas.json": hash(schemasJson),
        "THIRD_PARTY_NOTICES.txt": hash(notices),
      },
    };
    expect(() =>
      verifyArtifacts({
        "manifest.json": JSON.stringify(manifest),
        "validators.mjs": validatorsMjs,
        "validators.d.mts": validatorsDts,
        "schemas.json": schemasJson,
        "THIRD_PARTY_NOTICES.txt": notices,
      }),
    ).not.toThrow();

    // Broken #/ pointer must NOT fall back to root $defs
    const broken = {
      type: "object",
      $defs: { item: { type: "string" } },
      properties: { value: { $ref: "#/properties/nonexistent/$defs/item" } },
    };
    expect(() => resolveRefs(broken, 32, "broken")).toThrow(/Unresolvable/);
  });

  it("gates CLI exec, validate, and describe on exact capability and exports probe from toolkit", async () => {
    const { Command } = await import("commander");
    const { verifyExactNumbersRuntime: toolkitProbe } = await import("../src/toolkit/index.js");
    const { registerDescribeCommand, registerExecCommand, registerValidateCommand } = await import("../src/cli/discovery.js");
    const { CliExit, setExitHandler } = await import("../src/cli/exit.js");

    expect(toolkitProbe).toBe(verifyExactNumbersRuntime);

    const registry = new candidateCore.Registry();
    let calls = 0;
    registry.register("ledger.cli_gate", {
      inputSchema: { type: "object", properties: { value: money }, required: ["value"] },
      outputSchema: { type: "object" },
      description: "Echo",
      execute(data: unknown) {
        calls++;
        return data;
      },
    });
    const executor = new candidateCore.Executor({
      registry,
      authorizer: new candidateCore.AllowAllAuthorizer(),
      auditSink: new candidateCore.InMemoryAuditSink(),
    });

    const runCli = async (argv: string[]): Promise<number> => {
      const root = new Command("apcli").exitOverride();
      registerDescribeCommand(root, registry);
      registerExecCommand(root, registry, executor, { hostConfig: false, printResult: false });
      registerValidateCommand(root, registry, executor, false);
      let code = 0;
      setExitHandler((c) => {
        code = c;
        throw new CliExit(c);
      });
      try {
        await root.parseAsync(["node", "apcli", ...argv]);
      } catch (err) {
        if (err instanceof CliExit) return code;
        return 1;
      } finally {
        setExitHandler(null);
      }
      return code;
    };

    const descCode = await runCli(["describe", "ledger.cli_gate", "--format", "json"]);
    expect(descCode === 0).toBe(supported);

    const execBadCode = await runCli(["exec", "ledger.cli_gate", "--input", '{"value":"10.00"}']);
    expect(execBadCode).not.toBe(0);
    expect(calls).toBe(0);

    const execOkCode = await runCli(["exec", "ledger.cli_gate", "--input", '{"value":"1.00"}']);
    expect(execOkCode === 0).toBe(supported);
    expect(calls).toBe(supported ? 1 : 0);

    const { mkdtempSync, writeFileSync, rmSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");
    const dir = mkdtempSync(join(tmpdir(), "apcli-exact-"));
    try {
      const badFile = join(dir, "bad.json");
      const okFile = join(dir, "ok.json");
      writeFileSync(badFile, '{"value":"10.00"}');
      writeFileSync(okFile, '{"value":"1.00"}');
      const valBadCode = await runCli(["validate", "ledger.cli_gate", "--input", badFile]);
      expect(valBadCode).not.toBe(0);
      const valOkCode = await runCli(["validate", "ledger.cli_gate", "--input", okFile]);
      expect(valOkCode === 0).toBe(supported);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("checks executor registry live definitions on CLI generic exec and validate", async () => {
    const { Command } = await import("commander");
    const { registerExecCommand, registerValidateCommand } = await import("../src/cli/discovery.js");
    const { CliExit, setExitHandler } = await import("../src/cli/exit.js");
    const { mkdtempSync, writeFileSync, rmSync } = await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");

    const cliRegistry = new candidateCore.Registry();
    cliRegistry.register("ledger.split", {
      inputSchema: { type: "object", properties: { value: { type: "string" } }, required: ["value"] },
      outputSchema: { type: "object" },
      description: "Plain CLI descriptor",
      execute(data: unknown) {
        return data;
      },
    });

    const execRegistry = new candidateCore.Registry();
    let calls = 0;
    execRegistry.register("ledger.split", {
      inputSchema: { type: "object", properties: { value: money }, required: ["value"] },
      outputSchema: { type: "object" },
      description: "Exact executor descriptor",
      execute(data: unknown) {
        calls++;
        return data;
      },
    });

    const executor = new candidateCore.Executor({
      registry: execRegistry,
      authorizer: new candidateCore.AllowAllAuthorizer(),
      auditSink: new candidateCore.InMemoryAuditSink(),
    });

    const runCli = async (argv: string[], exec: any = executor): Promise<number> => {
      const root = new Command("apcli").exitOverride();
      registerExecCommand(root, cliRegistry, exec, { hostConfig: false, printResult: false });
      registerValidateCommand(root, cliRegistry, exec, false);
      let code = 0;
      setExitHandler((c) => {
        code = c;
        throw new CliExit(c);
      });
      try {
        await root.parseAsync(["node", "apcli", ...argv]);
      } catch (err) {
        if (err instanceof CliExit) return code;
        return 1;
      } finally {
        setExitHandler(null);
      }
      return code;
    };

    const execBadCode = await runCli(["exec", "ledger.split", "--input", '{"value":"10.00"}']);
    expect(execBadCode).not.toBe(0);
    expect(calls).toBe(0);

    const execOkCode = await runCli(["exec", "ledger.split", "--input", '{"value":"1.00"}']);
    expect(execOkCode === 0).toBe(supported);
    expect(calls).toBe(supported ? 1 : 0);

    const dryBadCode = await runCli(["exec", "ledger.split", "--dry-run", "--input", '{"value":"10.00"}']);
    expect(dryBadCode).not.toBe(0);

    // Unverifiable custom executor backed by execRegistry must be rejected before call/validate.
    let unverifiedCalls = 0;
    let unverifiedValidates = 0;
    const unverifiedExecutor = {
      registry: execRegistry,
      async call(_id: string, data: unknown) {
        unverifiedCalls++;
        return data;
      },
      async validate() {
        unverifiedValidates++;
        return { valid: true, checks: [] };
      },
    };
    const unverifiedExecCode = await runCli(["exec", "ledger.split", "--input", '{"value":"10.00"}'], unverifiedExecutor);
    expect(unverifiedExecCode).not.toBe(0);
    expect(unverifiedCalls).toBe(0);

    const dir = mkdtempSync(join(tmpdir(), "apcli-split-exact-"));
    try {
      const badFile = join(dir, "bad.json");
      const okFile = join(dir, "ok.json");
      writeFileSync(badFile, '{"value":"10.00"}');
      writeFileSync(okFile, '{"value":"1.00"}');

      const valBadCode = await runCli(["validate", "ledger.split", "--input", badFile]);
      expect(valBadCode).not.toBe(0);

      const valOkCode = await runCli(["validate", "ledger.split", "--input", okFile]);
      expect(valOkCode === 0).toBe(supported);

      const unverifiedValCode = await runCli(["validate", "ledger.split", "--input", badFile], unverifiedExecutor);
      expect(unverifiedValCode).not.toBe(0);
      expect(unverifiedValidates).toBe(0);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

it("resolves canonical array indices only", () => {
  const path = new URL("../../conformance/cli/fixtures/pointer_indices.json", import.meta.url);
  for (const { segment, expected } of JSON.parse(readFileSync(path, "utf8"))) {
    const resolve = () => resolveRefs({
      prefixItems: [{ type: "string" }, { type: "integer" }],
      properties: { value: { $ref: "#/prefixItems/" + segment } },
    }, 32, "test.pointer");
    if (expected === null) expect(resolve).toThrow(/Unresolvable/);
    else expect(resolve()).toMatchObject({ properties: { value: { type: expected } } });
  }
});

it("rejects unrelated failures when probing an unknown version", () => {
  let count = 0;
  const fake = {
    hasCapability: () => true,
    jsonSchemaToTypeBox: () => {
      if (++count === 3) throw new Error("unrelated");
      return count;
    },
    SchemaValidator: class {
      validate({ value }: { value: unknown }, n: number) {
        return { valid: n === 1 ? value === "1.00" || value === "9.99" : value === "1.99" };
      }
    },
  };
  expect(() => verifyExactNumbersRuntime(fake)).toThrow(/SCHEMA_PARSE_ERROR/);
});
