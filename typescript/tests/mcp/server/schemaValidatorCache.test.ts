import { Registry } from "apcore-js";
import Ajv2020 from "ajv/dist/2020.js";
import { afterEach, expect, it, vi } from "vitest";
import { addStructuredOutput, validateMcpObject } from "../../../src/mcp/server/structured-output.js";
import { loadFixture } from "../conformance-fixtures.js";

const fixture = loadFixture<{
  test_cases: Array<{ id: string; schema: Record<string, unknown>; value: object; valid: boolean }>;
}>("schema_validator_cache.json");
if (!fixture) throw new Error("Missing schema_validator_cache.json");

afterEach(() => { vi.restoreAllMocks(); });

it("revalidates the current MCP output after replacing the schema", () => {
  const outputSchema = { type: "object" as const };
  const tool = { name: "example", inputSchema: { type: "object" as const }, outputSchema };
  for (const { id, schema, value, valid } of fixture.test_cases) {
    for (const key of Object.keys(outputSchema)) Reflect.deleteProperty(outputSchema, key);
    Object.assign(outputSchema, schema);
    const result = addStructuredOutput({ content: [{ type: "text", text: JSON.stringify(value) }] }, tool);
    expect(!result.isError, id).toBe(valid);
    expect(result.structuredContent, id).toEqual(valid ? value : undefined);
  }
});

it("compiles detached snapshots once, isolates edits and evicts least recently used schemas", () => {
  const compile = vi.spyOn(Ajv2020.prototype, "compile");
  const schema = { title: "snapshot", type: "object", properties: { n: { type: "integer" } } };
  const original = structuredClone(schema);
  expect(validateMcpObject(schema, { n: 1 })).toBe(true);
  expect(validateMcpObject({ properties: structuredClone(schema.properties), type: "object", title: "snapshot" }, { n: "1" })).toBe(false);
  expect(compile).toHaveBeenCalledTimes(1);
  schema.properties.n.type = "string";
  expect(validateMcpObject(schema, { n: "1" })).toBe(true);
  expect(validateMcpObject(original, { n: "1" })).toBe(false);
  expect(compile).toHaveBeenCalledTimes(2);
  for (let i = 0; i < 127; ++i) validateMcpObject({ title: "evict-" + i }, {});
  compile.mockClear();
  validateMcpObject(original, {});
  expect(compile).not.toHaveBeenCalled();
  validateMcpObject(schema, {});
  expect(compile).toHaveBeenCalledTimes(1);
});

it("does not retain oversized schemas or failed preparations", () => {
  const compile = vi.spyOn(Ajv2020.prototype, "compile");
  for (let i = 0; i < 2; ++i) {
    expect(validateMcpObject({ title: "x".repeat(65537), required: ["x"] }, {})).toBe(false);
    expect(() => validateMcpObject({ $ref: "#/missing" }, {})).toThrow();
  }
  expect(compile).toHaveBeenCalledTimes(4);
});

it("reuses detached Registry definitions and honors a replacement in the same slot", async () => {
  const registry = new Registry();
  const id = "cache.example";
  const register = (type: string) => registry.register(id, {
    description: "Cache probe",
    inputSchema: { type: "object" },
    outputSchema: { title: id, type: "object", properties: { count: { type } } },
    execute: async () => ({}),
  });
  const schema = () => {
    const descriptor = registry.getDefinition(id);
    if (!descriptor) throw new Error("Missing test module");
    return descriptor.outputSchema;
  };
  await register("integer");
  const compile = vi.spyOn(Ajv2020.prototype, "compile");
  expect(validateMcpObject(schema(), { count: 1 })).toBe(true);
  expect(validateMcpObject(schema(), { count: "1" })).toBe(false);
  expect(compile).toHaveBeenCalledTimes(1);
  await registry.unregister(id);
  await register("string");
  expect(validateMcpObject(schema(), { count: 1 })).toBe(false);
  expect(validateMcpObject(schema(), { count: "1" })).toBe(true);
  expect(compile).toHaveBeenCalledTimes(2);
});

it("rejects asynchronous validators at the synchronous output boundary", () => {
  expect(() => validateMcpObject({ $async: true, type: "object" }, {})).toThrow(/synchronous/);
});

it("normalizes omitted optional fields just as tool publication does", () => {
  const schema = { type: "object" as const, properties: { q: { type: "string", description: undefined } } };
  const tool = { name: "example", inputSchema: { type: "object" as const }, outputSchema: schema };
  const result = addStructuredOutput({ content: [{ type: "text", text: '{"q":"ok"}' }] }, tool);
  expect(result.structuredContent).toEqual({ q: "ok" });
  expect(validateMcpObject(schema, { q: 1 })).toBe(false);
  expect(() => validateMcpObject({ enum: [undefined] }, {})).toThrow();
  expect(() => validateMcpObject({ minimum: Infinity }, {})).toThrow();
});
