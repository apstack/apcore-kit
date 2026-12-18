"""Skill document synchronization planning and safety.

The synchronizer is virtual-filesystem based so callers can preview a complete
batch before touching disk. A host adapter can replay the returned plan.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Iterable, Mapping

__all__ = ["SkillSync", "SkillSyncError", "SyncTarget"]


class SkillSyncError(Exception):
    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code


@dataclass
class SyncTarget:
    agent_id: str
    project_rel_path: str
    user_rel_path: str | None = None
    user_rel_path_by_os: Mapping[str, str] = field(default_factory=dict)


_DEFAULT_TARGETS: dict[str, str] = {
    "codex": ".agents/skills/<skill_name>",
    "gemini": ".agents/skills/<skill_name>",
    "claude": ".claude/skills/<skill_name>",
}


@dataclass
class SkillSync:
    skill_name: str
    content_utf8: str
    files_utf8: dict[str, str] = field(default_factory=dict)
    links: set[str] = field(default_factory=set)

    def _target_paths(
        self,
        agent_ids: Iterable[str],
        *,
        scope: str,
        extra_targets: Iterable[SyncTarget | Mapping[str, Any]],
        platform: str,
    ) -> dict[str, list[str]]:
        extras = {}
        for target in extra_targets:
            if isinstance(target, SyncTarget):
                extras[target.agent_id] = target
            else:
                extras[str(target["agent_id"])] = SyncTarget(
                    agent_id=str(target["agent_id"]),
                    project_rel_path=str(target["project_rel_path"]),
                    user_rel_path=target.get("user_rel_path"),
                    user_rel_path_by_os=target.get("user_rel_path_by_os", {}),
                )

        by_path: dict[str, list[str]] = {}
        for agent_id in agent_ids:
            target = extras.get(agent_id)
            if target is None:
                pattern = _DEFAULT_TARGETS.get(agent_id)
                if pattern is None:
                    raise SkillSyncError("SKILL_UNKNOWN_AGENT", f"unknown agent id {agent_id!r}")
                rel = pattern
            elif scope == "user":
                rel = target.user_rel_path_by_os.get(platform) or target.user_rel_path or target.project_rel_path
            else:
                rel = target.project_rel_path
            path = rel.replace("<skill_name>", self.skill_name).rstrip("/") + "/SKILL.md"
            by_path.setdefault(path, []).append(agent_id)
        return by_path

    def _has_symlink(self, path: str) -> bool:
        parts = path.split("/")
        for i in range(1, len(parts)):
            if "/".join(parts[:i]) in self.links:
                return True
        return path in self.links

    def sync(
        self,
        *,
        agent_ids: Iterable[str] = ("codex",),
        force: bool = False,
        dry_run: bool = False,
        scope: str = "project",
        extra_targets: Iterable[SyncTarget | Mapping[str, Any]] = (),
        platform: str = "linux",
        fail_before_replace: str | None = None,
    ) -> dict[str, Any]:
        targets = self._target_paths(
            agent_ids, scope=scope, extra_targets=extra_targets, platform=platform
        )
        plan: list[dict[str, Any]] = []
        conflicts: list[str] = []
        for path, ids in targets.items():
            if self._has_symlink(path):
                raise SkillSyncError("SKILL_SYMLINK_REFUSED", path)
            existing = self.files_utf8.get(path)
            if existing is None:
                action = "create"
            elif existing == self.content_utf8:
                action = "unchanged"
            elif force:
                action = "replace"
            else:
                action = "conflict"
                conflicts.append(path)
            plan.append({"path": path, "action": action, "agent_ids": ids})

        if conflicts:
            raise SkillSyncError("SKILL_CONFLICT", ", ".join(conflicts))

        result: dict[str, Any] = {"plan": plan, "writes": 0}
        if dry_run:
            return result

        completed: list[str] = []
        for entry in plan:
            if entry["action"] == "unchanged":
                continue
            if fail_before_replace is not None and entry["path"] == fail_before_replace:
                result["completed_paths"] = completed
                result["failed_path"] = entry["path"]
                result["unattempted_paths"] = [
                    item["path"]
                    for item in plan
                    if item["path"] not in completed and item["path"] != entry["path"]
                ]
                return result
            self.files_utf8[entry["path"]] = self.content_utf8
            completed.append(entry["path"])
            result["writes"] += 1
        return result

    def remove(
        self,
        *,
        agent_ids: Iterable[str] = ("codex",),
        scope: str = "project",
        extra_targets: Iterable[SyncTarget | Mapping[str, Any]] = (),
        platform: str = "linux",
    ) -> dict[str, Any]:
        targets = self._target_paths(
            agent_ids, scope=scope, extra_targets=extra_targets, platform=platform
        )
        for path in targets:
            self.files_utf8.pop(path, None)
        return {"files_utf8": dict(self.files_utf8)}

    def list_installed(self) -> list[str]:
        return sorted(path for path in self.files_utf8 if path.endswith("/SKILL.md"))
