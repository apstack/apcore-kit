import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { SkillSync, SkillSyncError } from "apcore-kit/toolkit";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/cli/fixtures/skill_sync.json"), "utf8"),
);
const DEFAULTS = FIXTURE.defaults;
const PLATFORM = process.platform;

describe("skill_sync.json", () => {
  it.each(FIXTURE.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    if (tc.platforms && !tc.platforms.includes(PLATFORM)) return;
    const sync = new SkillSync({
      skillName: DEFAULTS.skill_name,
      contentUtf8: DEFAULTS.content_utf8,
      filesUtf8: tc.initial?.files_utf8 ?? {},
      links: (tc.initial?.links ?? []).map((link: any) => link.path),
    });

    for (const step of tc.steps) {
      const want = step.expect;
      let out: any;
      try {
        if (step.op === "sync") {
          out = sync.sync({
            agentIds: step.agent_ids ?? DEFAULTS.agent_ids,
            force: step.force ?? DEFAULTS.force,
            dryRun: step.dry_run ?? false,
            scope: step.scope ?? DEFAULTS.scope,
            extraTargets: step.extra_targets ?? [],
            platform: PLATFORM,
            failBeforeReplace: step.fail_before_replace,
          });
        } else if (step.op === "remove") {
          out = { ...sync.remove({
            agentIds: step.agent_ids ?? DEFAULTS.agent_ids,
            scope: step.scope ?? DEFAULTS.scope,
            extraTargets: step.extra_targets ?? [],
            platform: PLATFORM,
          }), writes: 0 };
        } else if (step.op === "list") {
          out = { installed_paths: sync.listInstalled(), writes: 0 };
        } else {
          throw new Error(`unhandled op ${step.op}`);
        }
      } catch (error) {
        expect(error).toBeInstanceOf(SkillSyncError);
        expect((error as SkillSyncError).code).toBe(want.error);
        if (want.files_utf8) expect(sync.filesUtf8).toEqual(want.files_utf8);
        continue;
      }
      if (want.files_utf8) expect(sync.filesUtf8).toEqual(want.files_utf8);
      if (want.writes !== undefined) expect(out.writes).toBe(want.writes);
      if (want.plan) expect(out.plan).toEqual(want.plan);
      if (want.installed_paths) expect(out.installed_paths).toEqual(want.installed_paths);
      if (want.completed_paths) expect(out.completed_paths).toEqual(want.completed_paths);
      if (want.failed_path) expect(out.failed_path).toBe(want.failed_path);
      if (want.unattempted_paths) expect(out.unattempted_paths).toEqual(want.unattempted_paths);
    }
  });
});
