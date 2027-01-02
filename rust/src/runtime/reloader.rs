//! Refactored `ManagedReloader` operating strictly through public Core `Registry` hooks.
//!
//! Zero `toolkit` imports, zero OS file-watcher (`notify`) imports, and zero
//! private `Registry` state access (0.3-layer-architecture.md §4.3).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use apcore::cancel::{CancelReason, CancelToken};
use apcore::clock::{Clock, SystemClock};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::lifecycle::{
    DrainAbortReason, DrainAbortedContext, DrainContext, DrainReasonKind, LifecycleEventFlush,
    LifecycleFailure, LifecycleKind, LifecycleModuleReport, LifecycleOutcome, LifecyclePhase,
    LifecycleReport, LifecycleStatus, ReloadOptions,
    ReloadTimeoutPolicy as CoreReloadTimeoutPolicy,
};
use apcore::module::Module;
use apcore::registry::{GenerationHandle, OwnedReload, Registry, SlotReloadReservation};

/// Drop guard ensuring a reload reservation is aborted and admissions reopened
/// whenever the reload future is cancelled or returns early before commit.
struct AbortOnDrop {
    registry: Arc<Registry>,
    ownership: OwnedReload,
    reservation: Option<SlotReloadReservation>,
    cleanup: Option<CancelledReload>,
    reopen_on_early_abort: bool,
}

struct CancelledReload {
    retiring: Arc<dyn Module>,
    candidate: Option<Arc<dyn Module>>,
    drain_token: CancelToken,
    operation_id: String,
}

async fn finish_compensation(
    registry: Arc<Registry>,
    ownership: OwnedReload,
    reservation: SlotReloadReservation,
    cleanup: CancelledReload,
    reason: DrainAbortReason,
) -> bool {
    ownership
        .scope(async {
            let mut guard = AbortOnDrop::new(registry, ownership.clone(), reservation.clone());
            cleanup.drain_token.cancel();
            if let Some(candidate) = cleanup.candidate {
                unload(candidate.as_ref()).await;
            }
            let ready = recover(
                cleanup.retiring.as_ref(),
                &reservation,
                cleanup.operation_id,
                reason,
            )
            .await;
            guard.abort_with_readiness(ready);
            ready
        })
        .await
}

impl AbortOnDrop {
    fn new(
        registry: Arc<Registry>,
        ownership: OwnedReload,
        reservation: SlotReloadReservation,
    ) -> Self {
        let reopen_on_early_abort = registry.admissions_open(&reservation.handle);
        Self {
            registry,
            ownership,
            reservation: Some(reservation),
            cleanup: None,
            reopen_on_early_abort,
        }
    }

    fn take(&mut self) -> Option<SlotReloadReservation> {
        self.reservation.take()
    }

    fn abort_now(&mut self) {
        self.abort_with_readiness(self.reopen_on_early_abort);
    }

    fn abort_with_readiness(&mut self, ready: bool) {
        if let Some(res) = self.reservation.take() {
            if ready {
                self.registry.abort_reload(res);
            } else {
                self.registry.abort_reload_retaining_closed(res);
            }
        }
    }

    async fn compensate(&mut self, reason: DrainAbortReason) -> bool {
        let reservation = self.take().expect("active reload reservation");
        let cleanup = self
            .cleanup
            .take()
            .expect("closed admissions have compensation state");
        let compensation = finish_compensation(
            Arc::clone(&self.registry),
            self.ownership.clone(),
            reservation,
            cleanup,
            reason,
        );
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            // The initiated compensation owns physical cleanup independently of the caller's wait.
            runtime.spawn(compensation).await.unwrap_or(false)
        } else {
            compensation.await
        }
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        let Some(reservation) = self.reservation.as_ref() else {
            return;
        };
        let Some(cleanup) = self.cleanup.take() else {
            self.abort_now();
            return;
        };
        if cleanup.candidate.is_none() && cleanup.retiring.as_drainable().is_none() {
            self.abort_now();
            return;
        }
        let reservation = reservation.clone();
        self.reservation = None;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.registry.abort_reload_retaining_closed(reservation);
            return;
        };
        runtime.spawn(finish_compensation(
            Arc::clone(&self.registry),
            self.ownership.clone(),
            reservation,
            cleanup,
            DrainAbortReason::DrainError,
        ));
    }
}

async fn unload(module: &dyn Module) {
    if let Some(lifecycle) = module.as_async_lifecycle() {
        if let Err(error) = lifecycle.on_unload_async().await {
            tracing::warn!(%error, "Managed reload unload hook failed");
        }
    } else {
        module.on_unload();
    }
}

async fn retire(module: Arc<dyn Module>, ownership: OwnedReload) {
    let retirement = async move { ownership.scope(unload(module.as_ref())).await };
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let _ = runtime.spawn(retirement).await;
    } else {
        retirement.await;
    }
}

async fn recover(
    module: &dyn Module,
    reservation: &SlotReloadReservation,
    operation_id: String,
    abort_reason: DrainAbortReason,
) -> bool {
    let Some(drainable) = module.as_drainable() else {
        return true;
    };
    let recovery = DrainAbortedContext {
        operation_id,
        module_id: reservation.handle.module_id.clone(),
        abort_reason,
        cancel_token: CancelToken::new(),
    };
    drainable.on_drain_aborted(&recovery).await.is_ok()
}

async fn load_and_resume(
    candidate: &dyn Module,
    state: Option<serde_json::Value>,
) -> Result<(), (ModuleError, ReloadFailurePhase)> {
    if let Some(lifecycle) = candidate.as_async_lifecycle() {
        lifecycle
            .on_load_async()
            .await
            .map_err(|error| (error, ReloadFailurePhase::Loading))?;
        if let Some(state) = state {
            lifecycle
                .on_resume_async(state)
                .await
                .map_err(|error| (error, ReloadFailurePhase::Resuming))?;
        }
    } else {
        candidate
            .on_load()
            .map_err(|error| (error, ReloadFailurePhase::Loading))?;
        if let Some(state) = state {
            candidate.on_resume(state);
        }
    }
    Ok(())
}

pub type CandidateLoader =
    Arc<dyn Fn(&str, Option<&str>) -> Result<Arc<dyn Module>, ModuleError> + Send + Sync>;
pub type OnDrainAborted = Arc<dyn Fn(&GenerationHandle, usize) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadTimeoutPolicy {
    Abort,
    CancelAndDrain,
    ContinueWaiting,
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
    pub drain_timed_out: bool,
    pub previous_ready: Option<bool>,
    pub abort_reason: Option<DrainAbortReason>,
    pub error: Option<(ErrorCode, ReloadFailurePhase)>,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadFailurePhase {
    Draining,
    Suspending,
    Loading,
    Resuming,
    Committing,
}

impl ReloadFailurePhase {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draining => "draining",
            Self::Suspending => "suspending",
            Self::Loading => "loading",
            Self::Resuming => "resuming",
            Self::Committing => "committing",
        }
    }
}

#[derive(Debug, Default)]
pub struct ManagedReloadOptions {
    pub version_slot: Option<String>,
    pub timeout_ms: Option<i64>,
    pub timeout_policy: Option<ReloadTimeoutPolicy>,
    pub operation_id: Option<String>,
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
        self.reload_with_options(
            module_id,
            ManagedReloadOptions {
                version_slot: version_slot.map(str::to_string),
                timeout_ms,
                ..Default::default()
            },
        )
        .await
    }
}

#[async_trait]
impl apcore::ModuleReloader for ManagedReloader {
    async fn reload(
        &self,
        module_id: &str,
        options: Option<ReloadOptions>,
    ) -> Result<LifecycleReport, ModuleError> {
        let options = options.unwrap_or_default();
        let operation_id = uuid::Uuid::new_v4().to_string();
        let timeout_policy = options.on_drain_timeout.map(|policy| match policy {
            CoreReloadTimeoutPolicy::AbortReload => ReloadTimeoutPolicy::Abort,
            CoreReloadTimeoutPolicy::ContinueWaiting => ReloadTimeoutPolicy::ContinueWaiting,
        });
        let result = self
            .reload_with_options(
                module_id,
                ManagedReloadOptions {
                    timeout_ms: options.drain_timeout_ms.map(i64::from),
                    timeout_policy,
                    operation_id: Some(operation_id.clone()),
                    ..Default::default()
                },
            )
            .await?;
        let outcome = match result.outcome {
            ReloadOutcome::Reloaded => LifecycleOutcome::Reloaded,
            ReloadOutcome::Aborted if result.previous_ready == Some(true) => {
                LifecycleOutcome::RetainedReady
            }
            ReloadOutcome::Aborted => LifecycleOutcome::RetainedUnavailable,
        };
        let error = result.error.map(|(code, phase)| LifecycleFailure {
            code: code.wire_str().into(),
            phase: match phase {
                ReloadFailurePhase::Draining | ReloadFailurePhase::Suspending => {
                    LifecyclePhase::Draining
                }
                ReloadFailurePhase::Loading | ReloadFailurePhase::Committing => {
                    LifecyclePhase::Loading
                }
                ReloadFailurePhase::Resuming => LifecyclePhase::Resuming,
            },
        });
        Ok(LifecycleReport {
            operation_id,
            kind: LifecycleKind::Reload,
            status: if result.outcome == ReloadOutcome::Reloaded {
                LifecycleStatus::Completed
            } else {
                LifecycleStatus::Failed
            },
            modules: vec![LifecycleModuleReport {
                module_id: result.module_id,
                phase: LifecyclePhase::Done,
                outcome: Some(outcome),
                active_hook: None,
                drain_timed_out: result.drain_timed_out,
                abort_reason: result.abort_reason,
                compensation: None,
                active_at_unload: None,
                cleanup_pending: None,
                error,
            }],
            stop_reason: None,
            event_flush: LifecycleEventFlush::NotApplicable,
            error: None,
        })
    }
}

impl ManagedReloader {
    pub async fn reload_with_options(
        &self,
        module_id: &str,
        options: ManagedReloadOptions,
    ) -> Result<ReloadResult, ModuleError> {
        let ownership = self
            .registry
            .own_reload(module_id, options.version_slot.as_deref())?;
        ownership
            .scope(self.reload_owned(ownership.clone(), options))
            .await
    }

    async fn reload_owned(
        &self,
        ownership: OwnedReload,
        options: ManagedReloadOptions,
    ) -> Result<ReloadResult, ModuleError> {
        let reservation = ownership.reservation().clone();
        let handle = reservation.handle.clone();
        let operation_id = options
            .operation_id
            .unwrap_or_else(|| reservation.reservation_id.clone());
        let timeout_policy = options.timeout_policy.unwrap_or(self.timeout_policy);
        let mut guard =
            AbortOnDrop::new(Arc::clone(&self.registry), ownership, reservation.clone());
        let effective_timeout = options.timeout_ms.unwrap_or(self.drain_timeout_ms).max(0);
        let (retiring, _, current) = self
            .registry
            .resolve_slot_snapshot(&handle.module_id, Some(&handle.version_slot))?;
        if current != handle {
            return Err(ModuleError::new(
                apcore::errors::ErrorCode::ModuleReloadConflict,
                "The retiring slot changed before candidate loading",
            ));
        }
        let mut cancelled_leases = 0usize;

        // 1. Load & validate replacement candidate BEFORE closing admissions.
        let candidate = match (self.candidate_loader)(&handle.module_id, Some(&handle.version_slot))
        {
            Ok(c) => c,
            Err(err) => {
                let previous_ready = Some(guard.reopen_on_early_abort);
                guard.abort_now();
                return Ok(ReloadResult {
                    previous_ready,
                    error: Some((err.code, ReloadFailurePhase::Loading)),
                    ..aborted_reload(handle, 0, format!("candidate_load_failed: {}", err.message))
                });
            }
        };
        let input_schema = candidate.input_schema();
        let output_schema = candidate.output_schema();
        if let Err(message) = crate::exact_probe::check_schemas(&input_schema, &output_schema) {
            guard.abort_now();
            return Ok(ReloadResult {
                previous_ready: Some(guard.reopen_on_early_abort),
                error: Some((ErrorCode::GeneralInvalidInput, ReloadFailurePhase::Loading)),
                ..aborted_reload(handle, 0, format!("candidate_validation_failed: {message}"))
            });
        }
        if !input_schema.is_object() || !output_schema.is_object() {
            guard.abort_now();
            return Ok(ReloadResult { previous_ready: Some(guard.reopen_on_early_abort),
                error: Some((ErrorCode::GeneralInvalidInput, ReloadFailurePhase::Loading)),
                ..aborted_reload(handle, 0, "candidate_validation_failed: input_schema and output_schema must be JSON objects".to_string())
            });
        }

        // 2. Close admissions and wait for active leases to drain.
        if let Err(err) = self.registry.close_admissions(&reservation) {
            guard.abort_now();
            return Ok(ReloadResult {
                previous_ready: Some(guard.reopen_on_early_abort),
                error: Some((err.code, ReloadFailurePhase::Draining)),
                ..aborted_reload(
                    handle,
                    0,
                    format!("close_admissions_failed: {}", err.message),
                )
            });
        }

        let drain_token = CancelToken::new();
        guard.cleanup = Some(CancelledReload {
            retiring: Arc::clone(&retiring),
            candidate: None,
            drain_token: drain_token.clone(),
            operation_id: operation_id.clone(),
        });
        let default_clock = SystemClock::default();
        let clock = self.clock.as_deref().unwrap_or(&default_clock);
        let deadline_ms = clock.monotonic_ms().saturating_add(effective_timeout);
        let mut hook_timed_out = false;
        if let Some(drainable) = retiring.as_drainable() {
            let start = Instant::now();
            let deadline = start
                .checked_add(Duration::from_millis(effective_timeout as u64))
                .unwrap_or(start);
            let drain_context = DrainContext::new(
                operation_id,
                handle.module_id.clone(),
                DrainReasonKind::Reload,
                drain_token.clone(),
                deadline,
            );
            let draining = drainable.on_drain(&drain_context);
            tokio::pin!(draining);
            let hook_result = tokio::select! {
                biased;
                result = &mut draining => result,
                () = clock.sleep_until_ms(deadline_ms) => {
                    hook_timed_out = true;
                    drain_token.cancel();
                    draining.await
                }
            };
            if let Err(error) = hook_result {
                let abort_reason =
                    if hook_timed_out && matches!(timeout_policy, ReloadTimeoutPolicy::Abort) {
                        DrainAbortReason::DrainTimeout
                    } else {
                        DrainAbortReason::DrainError
                    };
                let ready = guard.compensate(abort_reason).await;
                return Ok(ReloadResult {
                    previous_ready: Some(ready),
                    drain_timed_out: hook_timed_out,
                    abort_reason: Some(abort_reason),
                    error: Some((error.code, ReloadFailurePhase::Draining)),
                    ..aborted_reload(handle, 0, format!("drain_hook_failed: {}", error.message))
                });
            }
        }

        let drained = !hook_timed_out
            && self
                .registry
                .wait_for_drain(
                    &handle,
                    Some(deadline_ms.saturating_sub(clock.monotonic_ms()).max(0)),
                    self.clock.clone(),
                )
                .await;

        if !drained {
            let remaining = self.registry.active_leases(&handle);
            match timeout_policy {
                ReloadTimeoutPolicy::Abort => {
                    let ready = guard.compensate(DrainAbortReason::DrainTimeout).await;
                    if let Some(cb) = &self.on_drain_aborted {
                        cb(&handle, remaining);
                    }
                    return Ok(ReloadResult {
                        previous_ready: Some(ready),
                        drain_timed_out: true,
                        abort_reason: Some(DrainAbortReason::DrainTimeout),
                        ..aborted_reload(
                            handle,
                            0,
                            format!("drain_timeout_aborted ({remaining} active leases)"),
                        )
                    });
                }
                ReloadTimeoutPolicy::CancelAndDrain => {
                    drain_token.cancel();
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
                        let ready = guard.compensate(DrainAbortReason::DrainTimeout).await;
                        if let Some(cb) = &self.on_drain_aborted {
                            cb(&handle, still);
                        }
                        return Ok(ReloadResult {
                            previous_ready: Some(ready),
                            drain_timed_out: true,
                            abort_reason: Some(DrainAbortReason::DrainTimeout),
                            ..aborted_reload(
                                handle,
                                cancelled_leases,
                                format!("post_cancel_drain_timeout ({still} active leases)"),
                            )
                        });
                    }
                }
                ReloadTimeoutPolicy::ContinueWaiting => {
                    self.registry
                        .wait_for_drain(&handle, None, self.clock.clone())
                        .await;
                }
            }
        }

        // Capture drained state and prepare the candidate before publishing it.
        let state = if let Some(lifecycle) = retiring.as_async_lifecycle() {
            lifecycle.on_suspend_async().await
        } else {
            Ok(retiring.on_suspend())
        };
        let state = match state.and_then(|state| {
            if state.as_ref().is_some_and(|value| !value.is_object()) {
                Err(ModuleError::invalid_input(
                    "on_suspend must return a JSON object or None",
                ))
            } else {
                Ok(state)
            }
        }) {
            Ok(state) => state,
            Err(error) => {
                let ready = guard.compensate(DrainAbortReason::DrainError).await;
                return Ok(ReloadResult {
                    previous_ready: Some(ready),
                    drain_timed_out: !drained,
                    error: Some((error.code, ReloadFailurePhase::Suspending)),
                    ..aborted_reload(
                        handle,
                        cancelled_leases,
                        format!("suspend_failed: {}", error.message),
                    )
                });
            }
        };
        guard
            .cleanup
            .as_mut()
            .expect("closed admissions have cleanup state")
            .candidate = Some(Arc::clone(&candidate));
        let result = match load_and_resume(candidate.as_ref(), state).await {
            Ok(()) => self
                .registry
                .commit_replace(reservation.clone(), Arc::clone(&candidate))
                .map_err(|error| (error, ReloadFailurePhase::Committing)),
            Err(error) => Err(error),
        };
        match result {
            Ok(new_handle) => {
                let _ = guard.take();
                retire(retiring, guard.ownership.clone()).await;
                Ok(ReloadResult {
                    module_id: new_handle.module_id,
                    version_slot: new_handle.version_slot,
                    outcome: ReloadOutcome::Reloaded,
                    previous_generation: handle.generation,
                    new_generation: new_handle.generation,
                    cancelled_leases,
                    reason: None,
                    drain_timed_out: !drained,
                    previous_ready: None,
                    abort_reason: None,
                    error: None,
                })
            }
            Err((err, phase)) => {
                let ready = guard.compensate(DrainAbortReason::DrainError).await;
                Ok(ReloadResult {
                    previous_ready: Some(ready),
                    drain_timed_out: !drained,
                    error: Some((err.code, phase)),
                    ..aborted_reload(
                        handle,
                        cancelled_leases,
                        format!("commit_failed: {}", err.message),
                    )
                })
            }
        }
    }
}

fn aborted_reload(
    handle: GenerationHandle,
    cancelled_leases: usize,
    reason: String,
) -> ReloadResult {
    ReloadResult {
        module_id: handle.module_id,
        version_slot: handle.version_slot,
        outcome: ReloadOutcome::Aborted,
        previous_generation: handle.generation,
        new_generation: handle.generation,
        cancelled_leases,
        reason: Some(reason),
        drain_timed_out: false,
        previous_ready: None,
        abort_reason: None,
        error: None,
    }
}
