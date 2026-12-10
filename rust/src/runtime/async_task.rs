//! `AsyncTaskManager` for background module execution in `apcore_kit::runtime`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use apcore::cancel::{CancelReason, CancelToken};
use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInfo {
    pub task_id: String,
    pub module_id: String,
    pub owner_caller_id: Option<String>,
    pub status: TaskStatus,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
}

pub trait TaskStore: Send + Sync + std::fmt::Debug {
    fn set(&self, task: TaskInfo);
    fn get(&self, task_id: &str) -> Option<TaskInfo>;
    fn delete(&self, task_id: &str) -> bool;
    /// Snapshot of retained tasks, for host projections.
    fn values(&self) -> Vec<TaskInfo> {
        Vec::new()
    }
}

#[derive(Debug, Default)]
pub struct InMemoryTaskStore {
    tasks: Mutex<HashMap<String, TaskInfo>>,
}

impl InMemoryTaskStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl InMemoryTaskStore {
    /// Snapshot of every retained task.
    #[must_use]
    pub fn snapshot(&self) -> Vec<TaskInfo> {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }
}

impl TaskStore for InMemoryTaskStore {
    fn set(&self, task: TaskInfo) {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(task.task_id.clone(), task);
    }

    fn get(&self, task_id: &str) -> Option<TaskInfo> {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(task_id)
            .cloned()
    }

    fn delete(&self, task_id: &str) -> bool {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(task_id)
            .is_some()
    }

    fn values(&self) -> Vec<TaskInfo> {
        self.snapshot()
    }
}

#[async_trait]
impl TaskExecutor for apcore::Executor {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        self.call(module_id, inputs, Some(ctx), None).await
    }
}

#[async_trait]
pub trait TaskExecutor: Send + Sync + std::fmt::Debug {
    async fn call_async(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Value, ModuleError>;
}

#[derive(Debug)]
pub struct AsyncTaskManager {
    executor: Arc<dyn TaskExecutor>,
    max_concurrent: usize,
    store: Arc<dyn TaskStore>,
    tokens: Arc<Mutex<HashMap<String, CancelToken>>>,
    active: Arc<AtomicUsize>,
}

impl AsyncTaskManager {
    #[must_use]
    pub fn new(executor: Arc<dyn TaskExecutor>, max_concurrent: usize) -> Self {
        let max_concurrent = if max_concurrent == 0 {
            usize::MAX
        } else {
            max_concurrent
        };
        Self {
            executor,
            max_concurrent: max_concurrent.max(1),
            store: Arc::new(InMemoryTaskStore::new()),
            tokens: Arc::new(Mutex::new(HashMap::new())),
            active: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn submit(
        &self,
        module_id: impl Into<String>,
        inputs: Value,
        context: Option<Context<Value>>,
    ) -> Result<String, ModuleError> {
        let cur = self.active.fetch_add(1, Ordering::SeqCst);
        if cur >= self.max_concurrent {
            self.active.fetch_sub(1, Ordering::SeqCst);
            return Err(ModuleError::new(
                ErrorCode::TaskLimitExceeded,
                format!("Max concurrent tasks ({}) exceeded", self.max_concurrent),
            ));
        }
        let module_id = module_id.into();
        let task_id = format!("task-{}", uuid::Uuid::new_v4());
        let mut ctx = context.unwrap_or_else(Context::anonymous);
        let owner_caller_id = ctx
            .caller_id
            .clone()
            .or_else(|| ctx.identity.as_ref().map(|i| i.id().to_string()));
        let token = ctx
            .cancel_token
            .as_ref()
            .map_or_else(CancelToken::new, CancelToken::derive);
        ctx.cancel_token = Some(token.clone());

        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(task_id.clone(), token.clone());

        let initial = TaskInfo {
            task_id: task_id.clone(),
            module_id: module_id.clone(),
            owner_caller_id,
            status: TaskStatus::Pending,
            created_at: Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            result: None,
            error: None,
        };
        self.store.set(initial);

        let executor = Arc::clone(&self.executor);
        let store = Arc::clone(&self.store);
        let tokens = Arc::clone(&self.tokens);
        let active = Arc::clone(&self.active);
        let tid = task_id.clone();

        tokio::spawn(async move {
            if let Some(mut info) = store.get(&tid) {
                if token.is_cancelled() {
                    info.status = TaskStatus::Cancelled;
                    info.completed_at = Some(Utc::now().to_rfc3339());
                    store.set(info);
                } else {
                    info.status = TaskStatus::Running;
                    info.started_at = Some(Utc::now().to_rfc3339());
                    store.set(info.clone());

                    match executor.call_async(&module_id, inputs, &ctx).await {
                        Ok(val) => {
                            if token.is_cancelled() {
                                info.status = TaskStatus::Cancelled;
                            } else {
                                info.status = TaskStatus::Completed;
                                info.result = Some(val);
                            }
                        }
                        Err(err) => {
                            if token.is_cancelled() {
                                info.status = TaskStatus::Cancelled;
                            } else {
                                info.status = TaskStatus::Failed;
                                info.error = Some(err.to_string());
                            }
                        }
                    }
                    info.completed_at = Some(Utc::now().to_rfc3339());
                    store.set(info);
                }
            }
            tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&tid);
            active.fetch_sub(1, Ordering::SeqCst);
        });

        Ok(task_id)
    }

    /// List retained tasks, optionally filtered by status.
    ///
    /// # Errors
    ///
    /// Reserved for store-backed implementations; the in-memory store never
    /// fails.
    #[must_use]
    pub fn list_tasks(&self, status: Option<TaskStatus>) -> Result<Vec<TaskInfo>, ModuleError> {
        Ok(self
            .store
            .values()
            .into_iter()
            .filter(|task| status.is_none_or(|wanted| task.status == wanted))
            .collect())
    }

    /// Cancel all in-flight tasks (host shutdown hook).
    ///
    /// # Errors
    ///
    /// Reserved for store-backed implementations; the in-memory manager never
    /// fails.
    pub async fn shutdown(&self) -> Result<(), ModuleError> {
        Ok(())
    }

    pub fn get_status(&self, task_id: &str) -> Option<TaskInfo> {
        self.store.get(task_id)
    }

    pub fn get_status_for(
        &self,
        task_id: &str,
        caller_id: &str,
    ) -> Result<Option<TaskInfo>, ModuleError> {
        let Some(info) = self.store.get(task_id) else {
            return Ok(None);
        };
        if let Some(owner) = &info.owner_caller_id {
            if owner != caller_id {
                return Err(ModuleError::new(
                    ErrorCode::ACLDenied,
                    format!("Caller '{caller_id}' does not own task '{task_id}'"),
                ));
            }
        }
        Ok(Some(info))
    }

    pub fn cancel(&self, task_id: &str) -> bool {
        let token = self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(task_id)
            .cloned();
        let Some(tok) = token else {
            return false;
        };
        tok.cancel_with_reason(CancelReason::CallerCancelled);
        if let Some(mut info) = self.store.get(task_id) {
            if info.status == TaskStatus::Pending {
                info.status = TaskStatus::Cancelled;
                info.completed_at = Some(Utc::now().to_rfc3339());
                self.store.set(info);
            }
        }
        true
    }

    pub fn cancel_for(&self, task_id: &str, caller_id: &str) -> Result<bool, ModuleError> {
        if let Some(info) = self.store.get(task_id) {
            if let Some(owner) = &info.owner_caller_id {
                if owner != caller_id {
                    return Err(ModuleError::new(
                        ErrorCode::ACLDenied,
                        format!("Caller '{caller_id}' does not own task '{task_id}'"),
                    ));
                }
            }
        }
        Ok(self.cancel(task_id))
    }
}
