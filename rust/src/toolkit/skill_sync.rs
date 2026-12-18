//! Skill document synchronization planning and safety.

use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSyncErrorCode {
    Conflict,
    SymlinkRefused,
    UnknownAgent,
}

#[derive(Debug, Clone)]
pub struct SkillSyncError {
    pub code: SkillSyncErrorCode,
    pub message: String,
}

impl std::fmt::Display for SkillSyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SkillSyncError {}

#[derive(Debug, Clone)]
pub struct SyncTarget {
    pub agent_id: String,
    pub project_rel_path: String,
    pub user_rel_path: Option<String>,
    pub user_rel_path_by_os: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct SkillSync {
    pub skill_name: String,
    pub content_utf8: String,
    pub files_utf8: HashMap<String, String>,
    pub links: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PlanEntry {
    pub path: String,
    pub action: String,
    pub agent_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SyncResult {
    pub plan: Vec<PlanEntry>,
    pub writes: usize,
    pub completed_paths: Vec<String>,
    pub failed_path: Option<String>,
    pub unattempted_paths: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    pub agent_ids: Vec<String>,
    pub force: bool,
    pub dry_run: bool,
    pub scope: String,
    pub extra_targets: Vec<SyncTarget>,
    pub platform: String,
    pub fail_before_replace: Option<String>,
}

fn default_target(agent: &str) -> Option<&'static str> {
    match agent {
        "codex" | "gemini" => Some(".agents/skills/<skill_name>"),
        "claude" => Some(".claude/skills/<skill_name>"),
        _ => None,
    }
}

impl SkillSync {
    #[must_use]
    pub fn new(skill_name: impl Into<String>, content_utf8: impl Into<String>) -> Self {
        Self {
            skill_name: skill_name.into(),
            content_utf8: content_utf8.into(),
            files_utf8: HashMap::new(),
            links: HashSet::new(),
        }
    }

    fn target_paths(
        &self,
        options: &SyncOptions,
    ) -> Result<BTreeMap<String, Vec<String>>, SkillSyncError> {
        let extras: HashMap<&str, &SyncTarget> = options
            .extra_targets
            .iter()
            .map(|target| (target.agent_id.as_str(), target))
            .collect();
        let mut by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for agent in &options.agent_ids {
            let rel = if let Some(target) = extras.get(agent.as_str()) {
                if options.scope == "user" {
                    target
                        .user_rel_path_by_os
                        .get(&options.platform)
                        .or(target.user_rel_path.as_ref())
                        .unwrap_or(&target.project_rel_path)
                        .clone()
                } else {
                    target.project_rel_path.clone()
                }
            } else {
                default_target(agent)
                    .ok_or_else(|| SkillSyncError {
                        code: SkillSyncErrorCode::UnknownAgent,
                        message: format!("unknown agent id {agent}"),
                    })?
                    .to_string()
            };
            let path = format!(
                "{}/SKILL.md",
                rel.replace("<skill_name>", &self.skill_name)
                    .trim_end_matches('/')
            );
            by_path.entry(path).or_default().push(agent.clone());
        }
        Ok(by_path)
    }

    fn has_symlink(&self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').collect();
        for i in 1..parts.len() {
            if self.links.contains(&parts[..i].join("/")) {
                return true;
            }
        }
        self.links.contains(path)
    }

    pub fn sync(&mut self, options: &SyncOptions) -> Result<SyncResult, SkillSyncError> {
        let targets = self.target_paths(options)?;
        let mut plan = Vec::new();
        let mut conflicts = Vec::new();
        for (path, ids) in targets {
            if self.has_symlink(&path) {
                return Err(SkillSyncError {
                    code: SkillSyncErrorCode::SymlinkRefused,
                    message: path,
                });
            }
            let action = match self.files_utf8.get(&path) {
                None => "create",
                Some(existing) if existing == &self.content_utf8 => "unchanged",
                Some(_) if options.force => "replace",
                Some(_) => {
                    conflicts.push(path.clone());
                    "conflict"
                }
            };
            plan.push(PlanEntry {
                path,
                action: action.to_string(),
                agent_ids: ids,
            });
        }
        if !conflicts.is_empty() {
            return Err(SkillSyncError {
                code: SkillSyncErrorCode::Conflict,
                message: conflicts.join(", "),
            });
        }
        let mut result = SyncResult {
            plan: plan.clone(),
            ..SyncResult::default()
        };
        if options.dry_run {
            return Ok(result);
        }
        for entry in plan {
            if entry.action == "unchanged" {
                continue;
            }
            if options.fail_before_replace.as_deref() == Some(entry.path.as_str()) {
                result.failed_path = Some(entry.path.clone());
                result.unattempted_paths = result
                    .plan
                    .iter()
                    .map(|item| item.path.clone())
                    .filter(|path| !result.completed_paths.contains(path) && path != &entry.path)
                    .collect();
                return Ok(result);
            }
            self.files_utf8
                .insert(entry.path.clone(), self.content_utf8.clone());
            result.completed_paths.push(entry.path);
            result.writes += 1;
        }
        Ok(result)
    }

    pub fn remove(&mut self, options: &SyncOptions) -> Result<(), SkillSyncError> {
        for path in self.target_paths(options)?.keys() {
            self.files_utf8.remove(path);
        }
        Ok(())
    }

    #[must_use]
    pub fn list_installed(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .files_utf8
            .keys()
            .filter(|path| path.ends_with("/SKILL.md"))
            .cloned()
            .collect();
        out.sort();
        out
    }
}
