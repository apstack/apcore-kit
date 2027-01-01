#!/usr/bin/env bash
# Compare unique documents and detached copies at the MCP validation boundary.
# Run from the repository root with the Python and TypeScript dev dependencies installed.
set -euo pipefail

uv run --project python --no-sync python - <<'PY'
import json
from copy import deepcopy
from pathlib import Path
from statistics import median
from time import perf_counter
from apcore_kit.mcp._schema_validators import validator_for

case = json.loads(Path("conformance/mcp/fixtures/schema_validator_cache.json").read_text())["test_cases"][0]
for mode, count in [("miss", 100), ("hit", 2000)]:
    samples = []
    for batch in range(7):
        schemas = [dict(deepcopy(case["schema"]), title="warm" if mode == "hit" else f"{batch}-{i}")
                   for i in range(count)]
        if mode == "hit":
            validator_for(schemas[0], "output").validate(case["value"])
        start = perf_counter()
        for schema in schemas:
            validator_for(schema, "output").validate(case["value"])
        samples.append((perf_counter() - start) * 1e6 / count)
    print(f"Python {mode}: {median(samples):.3f} us/call")
PY

(
cd typescript
node --import tsx --input-type=module <<'JS'
import { readFileSync } from "node:fs";
import { validateMcpObject } from "./src/mcp/server/structured-output.ts";

const item = JSON.parse(readFileSync("../conformance/mcp/fixtures/schema_validator_cache.json", "utf8")).test_cases[0];
for (const [mode, count] of [["miss", 100], ["hit", 2000]]) {
  const samples = [];
  for (let batch = 0; batch < 7; batch++) {
    const schemas = Array.from({length: count}, (_, i) => ({
      ...structuredClone(item.schema), title: mode === "hit" ? "warm" : `${batch}-${i}`,
    }));
    if (mode === "hit") validateMcpObject(schemas[0], item.value);
    const start = performance.now();
    for (const schema of schemas) {
      if (!validateMcpObject(schema, item.value)) throw new Error("Unexpected rejection");
    }
    samples.push((performance.now() - start) * 1000 / count);
  }
  console.log(`TypeScript ${mode}: ${samples.sort((a, b) => a - b)[3].toFixed(3)} us/call`);
}
JS
)

cargo test --manifest-path rust/Cargo.toml --locked --release --features mcp --lib \
    benchmark_mcp_schema_cache -- --ignored --nocapture
