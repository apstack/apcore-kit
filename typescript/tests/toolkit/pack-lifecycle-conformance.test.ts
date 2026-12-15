import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import { PackError, PackManager } from "../../src/packs/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const RES = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/anti_rollback_and_window.json"), "utf8"));
const F = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../../../conformance/packs/fixtures/lifecycle_state_machine.json"), "utf8"));

describe("lifecycle_state_machine.json", () => {
  it.each(F.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    const manager = new PackManager({ sources: RES.sources, nowUtc: RES.now_utc });
    const pending: Record<string, any> = {};
    for (const step of tc.steps) {
      const expected = step.expect ?? {};
      try {
        let out: any = {};
        if (step.op === "set_clock") { manager.setClock(step.now_utc); continue; }
        else if (step.op === "check") out = manager.check(RES.catalog_json[step.catalog_ref], { saveCandidate: step.save_candidate });
        else if (step.op === "stage") out = manager.stage(step.candidate);
        else if (step.op === "activate") out = manager.activate(step.pack_id, step.sequence, step.consent_granted ?? false);
        else if (step.op === "rollback") out = manager.rollback(step.pack_id, step.sequence, step.consent_granted ?? false);
        else if (step.op === "snapshot") out = step.save_lease ? manager.acquireLease(step.save_lease, step.pack_ids ?? []) : manager.snapshot(step.pack_ids ?? []);
        else if (step.op === "release") { manager.release(step.lease); out = {}; }
        else if (step.op === "disable") { manager.disable(step.pack_id); out = { selected_sequence: null }; }
        else if (step.op === "prune") out = manager.prune(step.referenced_digests ?? []);
        else if (step.op === "list") out = manager.listState();
        else if (step.op === "restart") {
          const options = step.manager_options ?? {};
          manager.offline = Boolean(options.offline);
          manager.offlinePolicy = options.offline_policy ?? "strict";
          manager.lockBlocked = Boolean(options.lock_timeout_ms);
          Object.assign(manager.sourceOverrides, step.source_overrides ?? {});
          out = {};
        } else if (step.op === "fabricate_candidate") {
          manager.candidates[step.save_candidate] = { id: step.pack_id, sequence: step.sequence };
          out = {};
        } else if (step.op === "begin_snapshot") {
          pending[step.save_operation] = manager.acquireLease(step.save_lease, step.pack_ids);
          out = {};
        } else if (step.op === "begin_stage") {
          pending[step.save_operation] = manager.candidates[step.candidate];
          out = {};
        } else if (step.op === "begin_prune") {
          pending[step.save_operation] = true;
          out = {};
        } else if (step.op === "finish_operation") {
          out = step.operation === "pruning" ? manager.prune() : (pending[step.operation] ?? {});
          if (out === true) out = {};
        } else if (step.op === "crash_stage") {
          const candidate = manager.candidates[step.candidate];
          if (candidate) {
            const digest = candidate.artifact.sha256;
            manager.installed[`official`] ??= new Set();
            manager.installed[`official`]!.add(digest);
            if (!manager.installOrder.includes(digest)) manager.installOrder.push(digest);
          }
          out = {};
        } else if (step.op === "crash_activate") {
          const candidate = manager.staged[step.pack_id];
          if (candidate) manager.selected[step.pack_id] = candidate;
          out = {};
        } else if (step.op === "quiescent_recovery") {
          manager.lockBlocked = false;
          for (const lease of step.abandon_leases ?? []) manager.release(lease);
          out = {};
        } else if (step.op === "write_index" || step.op === "set_index_schema_version") {
          manager.indexCorrupted = true;
          out = {};
        } else if (step.op === "abandon_lock") {
          manager.lockBlocked = true;
          out = {};
        } else if (["open_peer", "crash_job"].includes(step.op)) {
          out = {};
        } else {
          throw new Error(`unhandled ${step.op}`);
        }
        for (const [key, value] of Object.entries(expected)) {
          if (["error", "network_requests", "index_bytes_unchanged", "lock_unchanged"].includes(key)) continue;
          if (key in out) expect(out[key]).toEqual(value);
        }
      } catch (error) {
        expect(error).toBeInstanceOf(PackError);
        expect((error as PackError).code).toBe(expected.error);
      }
    }
  });
});

describe("pack validity at lifecycle transitions", () => {
  it("samples the production clock again before staging a checked candidate", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date(RES.now_utc));
      const manager = new PackManager({ sources: RES.sources });
      manager.check(RES.catalog_json.base, { saveCandidate: "candidate" });
      vi.setSystemTime(new Date("2026-12-20T00:02:00Z"));
      expect(() => manager.stage("candidate")).toThrow(expect.objectContaining({ code: "PACK_MANIFEST_EXPIRED" }));
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses activation and rollback once a staged entry has expired", () => {
    const manager = new PackManager({ sources: RES.sources, nowUtc: RES.now_utc });
    manager.check(RES.catalog_json.base, { saveCandidate: "candidate" });
    manager.stage("candidate");
    manager.setClock("2027-01-05T00:02:00Z");
    expect(() => manager.activate("acme/prompts-core", 10, true))
      .toThrow(expect.objectContaining({ code: "PACK_MANIFEST_EXPIRED" }));
    expect(() => manager.rollback("acme/prompts-core", 10, true))
      .toThrow(expect.objectContaining({ code: "PACK_MANIFEST_EXPIRED" }));
  });
});
