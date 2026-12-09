//! Refactored `ManagedReloader` operating strictly through public Core `Registry` hooks.
//!
//! Zero `toolkit` imports, zero OS file-watcher (`notify`) imports, and zero
//! private `Registry` state access (0.3-layer-architecture.md §4.3).

use std::sync::Arc;

use async_trait::async_trait;

use apcore::cancel::CancelReason;
use apcore::clock::Clock;
use apcore::errors::ModuleError;
use apcore::module::Module;
use apcore::registry::{GenerationHandle, Registry, SlotReloadReservation};

/// Drop guard ensuring a reload reservation is aborted and admissions reopened
/// whenever the reload future is cancelled or returns early before commit.
struct AbortOnDrop<'a> {
    registry: &'a Registry,
    reservation: Option<SlotReloadReservation>,
}

impl<'a> AbortOnDrop<'a> {
    fn new(registry: &'a Registry, reservation: SlotReloadReservation) -> Self {
        Self {
            registry,
            reservation: Some(reservation),
        }
    }

    fn take(&mut self) -> Option<SlotReloadReservation> {
        self.reservation.take()
    }

    fn abort_now(&mut self) {
        if let Some(res) = self.reservation.take() {
            self.registry.abort_reload(res);
        }
    }
}

impl Drop for AbortOnDrop<'_> {
    fn drop(&mut self) {
        self.abort_now();
    }
}

pub type CandidateLoader =
    Arc<dyn Fn(&str, Option<&str>) -> Result<Arc<dyn Module>, ModuleError> + Send + Sync>;
pub type OnDrainAborted = Arc<dyn Fn(&GenerationHandle, usize) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadTimeoutPolicy {
    Abort,
    CancelAndDrain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadOutcome {
    Reloaded,
    Aborted,
}

impl ReloadOutcome {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Reloaded => "reloaded",
            Self::Aborted => "aborted",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReloadResult {
    pub module_id: String,
    pub version_slot: String,
    pub outcome: ReloadOutcome,
    pub previous_generation: u64,
    pub new_generation: u64,
    pub cancelled_leases: usize,
    pub reason: Option<String>,
}

#[async_trait]
pub trait ModuleReloader: Send + Sync {
    async fn reload(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
        timeout_ms: Option<i64>,
    ) -> Result<ReloadResult, ModuleError>;
}

pub struct ManagedReloader {
    registry: Arc<Registry>,
    candidate_loader: CandidateLoader,
    drain_timeout_ms: i64,
    timeout_policy: ReloadTimeoutPolicy,
    cancel_reason: CancelReason,
    post_cancel_timeout_ms: i64,
    on_drain_aborted: Option<OnDrainAborted>,
    clock: Option<Arc<dyn Clock>>,
}

impl ManagedReloader {
    #[must_use]
    pub fn new(registry: Arc<Registry>, candidate_loader: CandidateLoader) -> Self {
        Self {
            registry,
            candidate_loader,
            drain_timeout_ms: 5_000,
            timeout_policy: ReloadTimeoutPolicy::Abort,
            cancel_reason: CancelReason::HostShutdown,
            post_cancel_timeout_ms: 5_000,
            on_drain_aborted: None,
            clock: None,
        }
    }

    #[must_use]
    pub fn with_drain_timeout_ms(mut self, ms: i64) -> Self {
        self.drain_timeout_ms = ms.max(0);
        self
    }

    #[must_use]
    pub fn with_timeout_policy(mut self, policy: ReloadTimeoutPolicy) -> Self {
        self.timeout_policy = policy;
        self
    }

    #[must_use]
    pub fn with_cancel_reason(mut self, reason: CancelReason) -> Self {
        self.cancel_reason = reason;
        self
    }

    #[must_use]
    pub fn with_post_cancel_timeout_ms(mut self, ms: i64) -> Self {
        self.post_cancel_timeout_ms = ms.max(0);
        self
    }

    #[must_use]
    pub fn with_on_drain_aborted(mut self, cb: OnDrainAborted) -> Self {
        self.on_drain_aborted = Some(cb);
        self
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }
}

#[async_trait]
impl ModuleReloader for ManagedReloader {
    async fn reload(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
        timeout_ms: Option<i64>,
    ) -> Result<ReloadResult, ModuleError> {
        let reservation = self.registry.begin_reload(module_id, version_slot)?;
        let handle = reservation.handle.clone();
        let mut guard = AbortOnDrop::new(&self.registry, reservation);
        let effective_timeout = timeout_ms.unwrap_or(self.drain_timeout_ms);
        let mut cancelled_leases = 0usize;

        // 1. Load & validate replacement candidate BEFORE closing admissions.
        let candidate = match (self.candidate_loader)(&handle.module_id, Some(&handle.version_slot))
        {
            Ok(c) => c,
            Err(err) => {
                guard.abort_now();
                return Ok(ReloadResult {
                    module_id: handle.module_id,
                    version_slot: handle.version_slot,
                    outcome: ReloadOutcome::Aborted,
                    previous_generation: handle.generation,
                    new_generation: handle.generation,
                    cancelled_leases: 0,
                    reason: Some(format!("candidate_load_failed: {err}")),
                });
            }
        };
        if !candidate.input_schema().is_object() || !candidate.output_schema().is_object() {
            guard.abort_now();
            return Ok(ReloadResult {
                module_id: handle.module_id,
                version_slot: handle.version_slot,
                outcome: ReloadOutcome::Aborted,
                previous_generation: handle.generation,
                new_generation: handle.generation,
                cancelled_leases: 0,
                reason: Some(
                    "candidate_validation_failed: input_schema and output_schema must be JSON objects"
                        .to_string(),
                ),
            });
        }

        // 2. Close admissions and wait for active leases to drain.
        if let Err(err) = self.registry.close_admissions(&handle) {
            guard.abort_now();
            return Ok(ReloadResult {
                module_id: handle.module_id,
                version_slot: handle.version_slot,
                outcome: ReloadOutcome::Aborted,
                previous_generation: handle.generation,
                new_generation: handle.generation,
                cancelled_leases: 0,
                reason: Some(format!("close_admissions_failed: {err}")),
            });
        }

        let drained = self
            .registry
            .wait_for_drain(&handle, Some(effective_timeout), self.clock.clone())
            .await;

        if !drained {
            let remaining = self.registry.active_leases(&handle);
            match self.timeout_policy {
                ReloadTimeoutPolicy::Abort => {
                    guard.abort_now();
                    if let Some(cb) = &self.on_drain_aborted {
                        cb(&handle, remaining);
                    }
                    return Ok(ReloadResult {
                        module_id: handle.module_id,
                        version_slot: handle.version_slot,
                        outcome: ReloadOutcome::Aborted,
                        previous_generation: handle.generation,
                        new_generation: handle.generation,
                        cancelled_leases: 0,
                        reason: Some(format!("drain_timeout_aborted ({remaining} active leases)")),
                    });
                }
                ReloadTimeoutPolicy::CancelAndDrain => {
                    cancelled_leases = self.registry.cancel_generation(&handle, self.cancel_reason);
                    let drained_after_cancel = self
                        .registry
                        .wait_for_drain(
                            &handle,
                            Some(self.post_cancel_timeout_ms),
                            self.clock.clone(),
                        )
                        .await;
                    if !drained_after_cancel {
                        let still = self.registry.active_leases(&handle);
                        guard.abort_now();
                        if let Some(cb) = &self.on_drain_aborted {
                            cb(&handle, still);
                        }
                        return Ok(ReloadResult {
                            module_id: handle.module_id,
                            version_slot: handle.version_slot,
                            outcome: ReloadOutcome::Aborted,
                            previous_generation: handle.generation,
                            new_generation: handle.generation,
                            cancelled_leases,
                            reason: Some(format!(
                                "post_cancel_drain_timeout ({still} active leases)"
                            )),
                        });
                    }
                }
            }
        }

        // 3. Validate candidate and atomically publish new generation.
        let Some(reservation) = guard.take() else {
            return Err(ModuleError::new(
                apcore::errors::ErrorCode::ModuleReloadConflict,
                "Reload reservation was already consumed",
            ));
        };
        let backup = reservation.clone();
        match self.registry.commit_replace(reservation, candidate) {
            Ok(new_handle) => Ok(ReloadResult {
                module_id: new_handle.module_id,
                version_slot: new_handle.version_slot,
                outcome: ReloadOutcome::Reloaded,
                previous_generation: handle.generation,
                new_generation: new_handle.generation,
                cancelled_leases,
                reason: None,
            }),
            Err(err) => {
                self.registry.abort_reload(backup);
                Ok(ReloadResult {
                    module_id: handle.module_id,
                    version_slot: handle.version_slot,
                    outcome: ReloadOutcome::Aborted,
                    previous_generation: handle.generation,
                    new_generation: handle.generation,
                    cancelled_leases,
                    reason: Some(format!("commit_failed: {err}")),
                })
            }
        }
    }
}
