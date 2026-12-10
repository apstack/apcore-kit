/** Skill document synchronization planning and safety. */

export class SkillSyncError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.name = "SkillSyncError";
    this.code = code;
  }
}

export interface SyncTarget {
  agentId: string;
  projectRelPath: string;
  userRelPath?: string;
  userRelPathByOs?: Record<string, string>;
}

export interface SkillSyncOptions {
  agentIds?: readonly string[];
  force?: boolean;
  dryRun?: boolean;
  scope?: "project" | "user";
  extraTargets?: readonly (SyncTarget | Record<string, any>)[];
  platform?: string;
  failBeforeReplace?: string;
}

const DEFAULT_TARGETS: Record<string, string> = {
  codex: ".agents/skills/<skill_name>",
  gemini: ".agents/skills/<skill_name>",
  claude: ".claude/skills/<skill_name>",
};

export class SkillSync {
  readonly skillName: string;
  readonly contentUtf8: string;
  readonly filesUtf8: Record<string, string>;
  readonly links: Set<string>;

  constructor(options: {
    skillName: string;
    contentUtf8: string;
    filesUtf8?: Record<string, string>;
    links?: Iterable<string>;
  }) {
    this.skillName = options.skillName;
    this.contentUtf8 = options.contentUtf8;
    this.filesUtf8 = { ...(options.filesUtf8 ?? {}) };
    this.links = new Set(options.links ?? []);
  }

  private targetPaths(options: SkillSyncOptions): Map<string, string[]> {
    const extras = new Map<string, SyncTarget>();
    for (const target of options.extraTargets ?? []) {
      if ("agentId" in target) extras.set(target.agentId, target as SyncTarget);
      else {
        extras.set(target.agent_id, {
          agentId: target.agent_id,
          projectRelPath: target.project_rel_path,
          userRelPath: target.user_rel_path,
          userRelPathByOs: target.user_rel_path_by_os,
        });
      }
    }
    const byPath = new Map<string, string[]>();
    for (const agentId of options.agentIds ?? ["codex"]) {
      const target = extras.get(agentId);
      let rel: string;
      if (!target) {
        const pattern = DEFAULT_TARGETS[agentId];
        if (!pattern) throw new SkillSyncError("SKILL_UNKNOWN_AGENT", `unknown agent id ${agentId}`);
        rel = pattern;
      } else if (options.scope === "user") {
        rel =
          target.userRelPathByOs?.[options.platform ?? process.platform] ??
          target.userRelPath ??
          target.projectRelPath;
      } else {
        rel = target.projectRelPath;
      }
      const path = `${rel.replace("<skill_name>", this.skillName).replace(/\/$/, "")}/SKILL.md`;
      const ids = byPath.get(path) ?? [];
      ids.push(agentId);
      byPath.set(path, ids);
    }
    return byPath;
  }

  private hasSymlink(path: string): boolean {
    const parts = path.split("/");
    for (let i = 1; i < parts.length; i++) {
      if (this.links.has(parts.slice(0, i).join("/"))) return true;
    }
    return this.links.has(path);
  }

  sync(options: SkillSyncOptions = {}): {
    plan: Array<{ path: string; action: string; agent_ids: string[] }>;
    writes: number;
    completed_paths?: string[];
    failed_path?: string;
    unattempted_paths?: string[];
  } {
    const targets = this.targetPaths(options);
    const plan: Array<{ path: string; action: string; agent_ids: string[] }> = [];
    const conflicts: string[] = [];
    for (const [path, ids] of targets) {
      if (this.hasSymlink(path)) throw new SkillSyncError("SKILL_SYMLINK_REFUSED", path);
      const existing = this.filesUtf8[path];
      let action: string;
      if (existing === undefined) action = "create";
      else if (existing === this.contentUtf8) action = "unchanged";
      else if (options.force) action = "replace";
      else {
        action = "conflict";
        conflicts.push(path);
      }
      plan.push({ path, action, agent_ids: ids });
    }
    if (conflicts.length > 0) throw new SkillSyncError("SKILL_CONFLICT", conflicts.join(", "));
    const result = { plan, writes: 0 };
    if (options.dryRun) return result;

    const completed: string[] = [];
    for (const entry of plan) {
      if (entry.action === "unchanged") continue;
      if (options.failBeforeReplace === entry.path) {
        return {
          ...result,
          completed_paths: completed,
          failed_path: entry.path,
          unattempted_paths: plan
            .map((item) => item.path)
            .filter((path) => !completed.includes(path) && path !== entry.path),
        };
      }
      this.filesUtf8[entry.path] = this.contentUtf8;
      completed.push(entry.path);
      result.writes++;
    }
    return result;
  }

  remove(options: SkillSyncOptions = {}): { files_utf8: Record<string, string> } {
    for (const path of this.targetPaths(options).keys()) delete this.filesUtf8[path];
    return { files_utf8: { ...this.filesUtf8 } };
  }

  listInstalled(): string[] {
    return Object.keys(this.filesUtf8)
      .filter((path) => path.endsWith("/SKILL.md"))
      .sort();
  }
}
