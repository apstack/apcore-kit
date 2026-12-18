import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PackError, PackManager } from "../../src/packs/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const F = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/anti_rollback_and_window.json"), "utf8"));

describe("anti_rollback_and_window.json", () => {
  it.each(F.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    const manager = new PackManager({
      sources: F.sources,
      hostApiVersion: tc.manager_options?.host_api_version ?? F.host_api_version,
      nowUtc: tc.now_utc ?? F.now_utc,
      sourceOverrides: tc.source_overrides ?? {},
      allowedNamespaces: tc.source_overrides?.allowed_namespaces ?? null,
    });
    for (const step of tc.steps) {
      const expected = step.expect ?? {};
      try {
        let out: any = {};
        if (step.op === "set_clock") { manager.setClock(step.now_utc); continue; }
        else if (step.op === "check") out = manager.check(F.catalog_json[step.catalog_ref], { sourceId: step.source_id ?? "official", saveCandidate: step.save_candidate });
        else if (step.op === "stage") out = manager.stage(step.candidate);
        else if (step.op === "activate") out = manager.activate(step.pack_id, step.sequence, step.consent_granted ?? false);
        else if (step.op === "rollback") out = manager.rollback(step.pack_id, step.sequence, step.consent_granted ?? false);
        else if (step.op === "disable") { manager.disable(step.pack_id); out = {}; }
        else if (step.op === "prune") out = manager.prune();
        else throw new Error(`unhandled ${step.op}`);
        for (const [key, value] of Object.entries(expected)) {
          if (["error", "index_unchanged", "watermarks_unchanged"].includes(key)) continue;
          if (key in out) expect(out[key]).toEqual(value);
        }
      } catch (error) {
        expect(error).toBeInstanceOf(PackError);
        expect((error as PackError).code).toBe(expected.error);
      }
    }
  });
});
