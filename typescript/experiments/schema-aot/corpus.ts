import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { Schema } from "../../src/schema/prepare.js";

export interface Case {
  id: string;
  schema: Schema;
  input: unknown;
  expected_valid: boolean;
}

interface Fixture {
  schema?: Schema;
  test_cases: Array<{
    id: string;
    schema?: Schema;
    input: unknown;
    expected_valid?: boolean;
    expected_valid_strict?: boolean;
    expected?: {valid: boolean};
  }>;
}

export async function corpus(): Promise<Case[]> {
  const root = process.env.APCORE_CORE_ROOT ?? fileURLToPath(new URL("../../../../apcore/", import.meta.url));
  const cases: Case[] = [];
  for (const name of ["keyword_parity", "validation", "hardening_constraints", "hardening_formats",
    "hardening_recursive", "hardening_union"]) {
    const path = resolve(root, "conformance/fixtures/schema_" + name + ".json");
    const fixture: Fixture = JSON.parse(await readFile(path, "utf8"));
    for (const c of fixture.test_cases) {
      const schema = c.schema ?? fixture.schema;
      const valid = c.expected_valid ?? c.expected_valid_strict ?? c.expected?.valid;
      if (!schema || typeof valid !== "boolean") throw new Error("Incomplete Core case " + c.id);
      cases.push({id: name === "keyword_parity" ? c.id : name + "." + c.id,
        schema, input: c.input, expected_valid: valid});
    }
  }
  const mcp = new URL("../../../conformance/mcp/fixtures/mcp_input_contract.json", import.meta.url);
  const {schema_cases} = JSON.parse(await readFile(mcp, "utf8"));
  for (const c of schema_cases) {
    for (const sample of c.samples) {
      cases.push({id: "mcp." + c.id + "." + sample.id, schema: c.input_schema,
        input: sample.arguments, expected_valid: sample.valid});
    }
  }
  if (cases.length < 240 || new Set(cases.map(c => c.id)).size !== cases.length) {
    throw new Error("Expected the complete Core and MCP samples with distinct IDs");
  }
  return cases;
}
