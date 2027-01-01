//! APCore Kit `app` host composition layer.
//!
//! Explicitly composes Core (`apcore`) with the optional Kit host layers
//! (`config`, `runtime`, `ops`, `toolkit`) without introducing any
//! `config <-> runtime` or `ops <-> toolkit` dependency edge, and without
//! importing a caller surface (`mcp`, `a2a`, `cli`, `packs`).

#![allow(clippy::result_large_err)]

use std::sync::Arc;

use crate::ops::usage::{UsageCollector, UsageObserver};
use apcore::approval::ApprovalHandler;
use apcore::errors::{ErrorCode, ErrorCodeRegistry, ModuleError};
use apcore::executor::Executor;
use apcore::registry::Registry;
use async_trait::async_trait;

use crate::config::executor_settings::EXECUTOR_SETTING_KEYS;
use crate::config::{compile_executor_settings, Config};
use crate::ops::sys_modules::{
    register_sys_modules, OpsLifecycleReloadOptions, OpsLifecycleReloadResult, OpsReloadHandler,
    RegisterSysModulesOptions,
};
use crate::ops::{MetricsCollector, MetricsObserver};
use crate::runtime::{ManagedReloadOptions, ManagedReloader, ReloadOutcome, ReloadTimeoutPolicy};
use crate::toolkit::register_toolkit_error_codes;

/// Adapter exposing an `ops` reload surface over a `runtime::ManagedReloader`
/// without creating an `ops -> runtime` dependency edge.
pub struct ManagedReloaderOpsAdapter {
    reloader: Arc<ManagedReloader>,
}

impl ManagedReloaderOpsAdapter {
    #[must_use]
    pub fn new(reloader: Arc<ManagedReloader>) -> Self {
        Self { reloader }
    }
}

impl std::fmt::Debug for ManagedReloaderOpsAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedReloaderOpsAdapter")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl OpsReloadHandler for ManagedReloaderOpsAdapter {
    async fn reload(&self, module_id: &str, timeout_ms: Option<i64>) -> Result<(), String> {
        self.reload_with_version(module_id, timeout_ms)
            .await
            .map(|_| ())
    }

    async fn reload_with_version(
        &self,
        module_id: &str,
        timeout_ms: Option<i64>,
    ) -> Result<Option<String>, String> {
        use crate::runtime::ModuleReloader;

        let result = self
            .reloader
            .reload(module_id, None, timeout_ms)
            .await
            .map_err(|error: ModuleError| error.to_string())?;
        if result.outcome == ReloadOutcome::Reloaded {
            Ok(Some(result.version_slot))
        } else {
            Err(result.reason.unwrap_or_else(|| "Reload aborted".into()))
        }
    }

    async fn reload_lifecycle(
        &self,
        module_id: &str,
        options: &OpsLifecycleReloadOptions,
    ) -> Result<OpsLifecycleReloadResult, ModuleError> {
        let timeout_policy = if options.continue_waiting {
            ReloadTimeoutPolicy::ContinueWaiting
        } else {
            ReloadTimeoutPolicy::Abort
        };
        let result = self
            .reloader
            .reload_with_options(
                module_id,
                ManagedReloadOptions {
                    timeout_ms: Some(options.timeout_ms),
                    timeout_policy: Some(timeout_policy),
                    operation_id: Some(options.operation_id.clone()),
                    ..Default::default()
                },
            )
            .await?;
        Ok(OpsLifecycleReloadResult {
            reloaded: result.outcome == ReloadOutcome::Reloaded,
            version_slot: Some(result.version_slot),
            drain_timed_out: result.drain_timed_out,
            previous_ready: result.previous_ready,
            abort_reason: result.abort_reason,
            error: result.error.map(|(code, phase)| (code, phase.as_str())),
        })
    }
}

/// Typed extension accepted by [`AppBuilder::use_extension`] (WR-09).
pub enum AppExtension {
    Normalizer(apcore::governed::InputNormalizer),
    AdmissionGuard(Arc<dyn apcore::resources::AdmissionGuard>),
    ResourceFactory(Arc<dyn apcore::resources::ResourceFactory>),
    UnitOfWorkFactory(Arc<dyn apcore::resources::UnitOfWorkFactory>),
    OutcomeObserver(Arc<dyn apcore::resources::OutcomeObserver>),
}

/// Composed host application returned by [`AppBuilder::build`].
pub struct APCoreApp {
    pub registry: Arc<Registry>,
    pub executor: Arc<Executor>,
    pub error_code_registry: ErrorCodeRegistry,
    pub config: Arc<Config>,
    pub sys_modules: Vec<String>,
    pub reloader: Option<Arc<ManagedReloader>>,
    pub metrics: Option<Arc<MetricsCollector>>,
    pub usage: Option<Arc<UsageCollector>>,
}

impl APCoreApp {
    /// Zero-config local application (PG-01): zero ACL probing, zero auto sys_modules, `audit_status=disabled`.
    ///
    /// # Errors
    ///
    /// Propagates assembly failures from [`AppBuilder::build`].
    pub fn local() -> Result<Self, ModuleError> {
        AppBuilder::local().build()
    }

    /// Structured 0.35 invocation returning a five-dimension [`apcore::InvocationOutcome`].
    pub async fn invoke(
        &self,
        module_id: &str,
        inputs: serde_json::Value,
        ctx: Option<&apcore::Context<serde_json::Value>>,
        version_hint: Option<&str>,
    ) -> apcore::InvocationOutcome<serde_json::Value> {
        self.executor
            .invoke(module_id, inputs, ctx, version_hint)
            .await
    }

    /// Structured 0.35 invocation with an explicit logical `invocation_id`.
    pub async fn invoke_with_id(
        &self,
        module_id: &str,
        inputs: serde_json::Value,
        ctx: Option<&apcore::Context<serde_json::Value>>,
        version_hint: Option<&str>,
        invocation_id: Option<&str>,
    ) -> apcore::InvocationOutcome<serde_json::Value> {
        self.executor
            .invoke_with_id(module_id, inputs, ctx, version_hint, invocation_id)
            .await
    }

    /// Reject post-build extension registration (WR-09: runtime chain is frozen after build).
    ///
    /// # Errors
    ///
    /// Always returns `CONFIG_INVALID` because extensions must be compiled via [`AppBuilder::use_extension`]
    /// prior to [`AppBuilder::build`].
    pub fn use_extension(&self, _extension: AppExtension) -> Result<(), ModuleError> {
        Err(ModuleError::new(
            apcore::errors::ErrorCode::Official("CONFIG_INVALID"),
            "Cannot register extensions via use_extension() after APCoreApp has been built",
        ))
    }

    /// Compile an explicit per-entry Core [`apcore::entry::BoundEntry`] validating real runtime components.
    ///
    /// The bound entry keeps the host extensions installed on the app's
    /// governed assembly (normalizers, admission guards, resource factories,
    /// unit-of-work factory, and outcome observers) while compiling its own
    /// entry authorizer, audit sink, and entry scope.
    ///
    /// # Errors
    ///
    /// Returns [`ModuleError`] if the entry configuration or supplied components violate the assembly matrix.
    pub fn bind(
        &self,
        entry_spec: &apcore::entry::EntrySpec,
        authorizer: Option<Arc<dyn apcore::authorizer::Authorizer>>,
        audit_sink: Option<Arc<dyn apcore::audit::AuditSink>>,
    ) -> Result<apcore::entry::BoundEntry, ModuleError> {
        let source_governance = self.executor.governed_config();
        let bound = apcore::entry::compile_bound_entry_with_approval(
            Arc::clone(&self.registry),
            entry_spec,
            authorizer,
            audit_sink,
            source_governance.and_then(|source| source.approval_handler.clone()),
            source_governance.and_then(|source| source.approval_audit_coordinator.clone()),
            std::collections::HashMap::new(),
        )?;
        let mut governed = bound
            .executor()
            .governed_config()
            .cloned()
            .unwrap_or_default();
        if let Some(source) = source_governance {
            governed.normalizers = source.normalizers.clone();
            governed.admission_guards = source.admission_guards.clone();
            governed.resource_factories = source.resource_factories.clone();
            governed.unit_of_work_factory = source.unit_of_work_factory.clone();
            governed.outcome_observers = source.outcome_observers.clone();
            governed.policy = source.policy.clone();
            governed.clock = source.clock.clone();
        }
        let scope = bound.scope().clone();
        let registry = Arc::clone(bound.registry());
        let executor_arc = Arc::clone(bound.executor());
        let settings = (*bound.executor().settings()).clone();
        drop(bound);
        let executor = match Arc::try_unwrap(executor_arc) {
            Ok(executor) => Arc::new(executor.with_governed(governed)),
            Err(_shared) => Arc::new(Executor::in_memory_governed_with_settings(
                Arc::clone(&registry),
                governed,
                settings,
            )),
        };
        if let Some(collector) = self.metrics.as_ref() {
            executor.add_outcome_observer(Arc::new(MetricsObserver::new(Arc::clone(collector))));
        }
        if let Some(collector) = self.usage.as_ref() {
            executor.add_outcome_observer(Arc::new(UsageObserver::new((**collector).clone())));
        }
        Ok(apcore::entry::BoundEntry::new(
            registry,
            executor,
            scope,
            std::collections::HashMap::new(),
        ))
    }
}

impl std::fmt::Debug for APCoreApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("APCoreApp")
            .field("sys_modules", &self.sys_modules)
            .field("has_reloader", &self.reloader.is_some())
            .finish_non_exhaustive()
    }
}

/// Builder for [`APCoreApp`].
#[derive(Default)]
pub struct AppBuilder {
    registry: Option<Arc<Registry>>,
    config: Option<Arc<Config>>,
    governed: Option<apcore::governed::GovernedConfig>,
    candidate_loader: Option<crate::runtime::CandidateLoader>,
    disable_metrics: bool,
    disable_usage: Option<bool>,
    register_sys_modules: Option<bool>,
    discover_acl: bool,
    explicit_authorizer: bool,
    explicit_acl: bool,
    explicit_audit: Option<apcore::entry::AuditDeclaration>,
    explicit_local_zero_config: Option<bool>,
}

impl AppBuilder {
    /// Default builder matching zero-config local behavior (PG-01):
    /// no ACL probing, no auto sys_modules, audit disabled until explicitly configured.
    #[must_use]
    pub fn new() -> Self {
        Self {
            disable_metrics: true,
            disable_usage: None,
            register_sys_modules: None,
            ..Self::default()
        }
    }

    /// Zero-config local application builder (PG-01): identical defaults to [`Self::new`].
    #[must_use]
    pub fn local() -> Self {
        Self::new()
    }

    #[must_use]
    pub fn with_discover_acl(mut self, discover: bool) -> Self {
        self.discover_acl = discover;
        self
    }

    #[must_use]
    pub fn with_audit_declaration(mut self, audit: apcore::entry::AuditDeclaration) -> Self {
        self.explicit_audit = Some(audit);
        self
    }

    #[must_use]
    pub fn with_local_zero_config(mut self, local: bool) -> Self {
        self.explicit_local_zero_config = Some(local);
        self
    }

    /// Register a typed extension into its fixed Core Executor slot with WR-09 validation.
    ///
    /// Rejects duplicate `UnitOfWorkFactory` committers and duplicate `InjectKey` registrations.
    ///
    /// # Errors
    ///
    /// Returns `CONFIG_INVALID` on duplicate committers, duplicate keys, or dependency cycles.
    pub fn use_extension(mut self, extension: AppExtension) -> Result<Self, ModuleError> {
        let mut governed = self.governed.take().unwrap_or_default();
        match extension {
            AppExtension::Normalizer(norm) => governed.normalizers.push(norm),
            AppExtension::AdmissionGuard(guard) => governed.admission_guards.push(guard),
            AppExtension::ResourceFactory(fac) => {
                let key = fac.inject_key_name().to_string();
                if governed
                    .resource_factories
                    .iter()
                    .any(|f| f.inject_key_name() == key)
                    || governed
                        .unit_of_work_factory
                        .as_ref()
                        .is_some_and(|u| u.inject_key_name() == key)
                {
                    return Err(ModuleError::new(
                        apcore::errors::ErrorCode::Official("CONFIG_INVALID"),
                        format!("Duplicate InjectKey '{key}' registered via use_extension()"),
                    ));
                }
                governed.resource_factories.push(fac);
            }
            AppExtension::UnitOfWorkFactory(uow) => {
                if governed.unit_of_work_factory.is_some() {
                    return Err(ModuleError::new(
                        apcore::errors::ErrorCode::Official("CONFIG_INVALID"),
                        "Duplicate UnitOfWorkFactory registered via use_extension(); at most one committer is allowed",
                    ));
                }
                let key = uow.inject_key_name().to_string();
                if governed
                    .resource_factories
                    .iter()
                    .any(|f| f.inject_key_name() == key)
                {
                    return Err(ModuleError::new(
                        apcore::errors::ErrorCode::Official("CONFIG_INVALID"),
                        format!("Duplicate InjectKey '{key}' for UnitOfWorkFactory"),
                    ));
                }
                governed.unit_of_work_factory = Some(uow);
            }
            AppExtension::OutcomeObserver(obs) => governed.outcome_observers.push(obs),
        }
        // Validate DAG (no cycles) and topologically order ResourceFactories
        validate_and_sort_resources(&mut governed)?;
        self.governed = Some(governed);
        Ok(self)
    }

    #[must_use]
    pub fn with_admission_guard(
        mut self,
        guard: Arc<dyn apcore::resources::AdmissionGuard>,
    ) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.admission_guards.push(guard);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_resource_factory(
        mut self,
        factory: Arc<dyn apcore::resources::ResourceFactory>,
    ) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.resource_factories.push(factory);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_unit_of_work_factory(
        mut self,
        factory: Arc<dyn apcore::resources::UnitOfWorkFactory>,
    ) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.unit_of_work_factory = Some(factory);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_outcome_observer(
        mut self,
        observer: Arc<dyn apcore::resources::OutcomeObserver>,
    ) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.outcome_observers.push(observer);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_approval_audit_coordinator(
        mut self,
        coord: Arc<dyn apcore::approval_scope::ApprovalAuditCoordinator>,
    ) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.approval_audit_coordinator = Some(coord);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn apcore::clock::Clock>) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.clock = Some(clock);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_registry(mut self, registry: Arc<Registry>) -> Self {
        self.registry = Some(registry);
        self
    }

    #[must_use]
    pub fn with_config(mut self, config: Arc<Config>) -> Self {
        self.config = Some(config);
        self
    }

    #[must_use]
    pub fn with_governed(mut self, governed: apcore::governed::GovernedConfig) -> Self {
        self.governed = Some(governed);
        self
    }

    /// Install a governed `Authorizer` as the app's sole access-control source.
    ///
    /// This is the 0.35 assembly path: hosts supply a Core `Authorizer` (the
    /// Kit `ACLAuthorizer` adapts the official ACL rule engine) instead of the
    /// legacy concrete-ACL bridge.
    #[must_use]
    pub fn with_authorizer(mut self, authorizer: Arc<dyn apcore::authorizer::Authorizer>) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.authorizer = Some(authorizer);
        self.governed = Some(governed);
        self.explicit_authorizer = true;
        self
    }

    /// Install the official Kit ACL rule engine through `ACLAuthorizer`.
    #[must_use]
    pub fn with_acl(mut self, acl: crate::config::ACL) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
        self.governed = Some(governed);
        self.explicit_acl = true;
        self
    }

    /// Install the governed-mode audit sink.
    ///
    /// Audit is disabled unless a real sink is supplied: configuring
    /// [`Self::with_authorizer`] or [`Self::with_acl`] alone does not require
    /// a sink, and omitting one sets `audit_status=disabled`. Use
    /// [`Self::with_audit_declaration`] with
    /// [`apcore::entry::AuditDeclaration::Required`] to make assembly fail
    /// closed when no sink is present.
    #[must_use]
    pub fn with_audit_sink(mut self, sink: Arc<dyn apcore::audit::AuditSink>) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.audit_sink = Some(sink);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_approval_handler(mut self, handler: Arc<dyn ApprovalHandler>) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.approval_handler = Some(handler);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_candidate_loader(mut self, loader: crate::runtime::CandidateLoader) -> Self {
        self.candidate_loader = Some(loader);
        self
    }

    #[must_use]
    pub fn with_metrics(mut self, enabled: bool) -> Self {
        self.disable_metrics = !enabled;
        self
    }

    #[must_use]
    pub fn with_usage(mut self, enabled: bool) -> Self {
        self.disable_usage = Some(!enabled);
        self
    }

    #[must_use]
    pub fn with_sys_modules(mut self, enabled: bool) -> Self {
        self.register_sys_modules = Some(enabled);
        self
    }

    /// Assemble the application.
    ///
    /// # Errors
    ///
    /// Returns a [`ModuleError`] when configuration, middleware assembly,
    /// error-code registration, or system-module registration fails.
    pub fn build(self) -> Result<APCoreApp, ModuleError> {
        let registry = self.registry.unwrap_or_else(|| Arc::new(Registry::new()));
        let configured_host = self.config.is_some();
        let config = self.config.unwrap_or_else(|| Arc::new(Config::default()));
        // Only a key the host actually declared is retired. Namespace defaults
        // must not trigger the check, and an explicit empty array or null is
        // still a declaration: a user who wrote the key at all is using the
        // retired surface.
        crate::config::reject_retired_config_keys(&config)?;

        let (mut error_code_registry, authority) = ErrorCodeRegistry::with_authority();
        crate::config::errors::register_config_error_codes(
            &mut error_code_registry,
            &authority.issue("config")?,
        )?;
        crate::runtime::errors::register_runtime_error_codes(
            &mut error_code_registry,
            &authority.issue("runtime")?,
        )?;
        crate::ops::errors::register_ops_error_codes(
            &mut error_code_registry,
            &authority.issue("ops")?,
        )?;
        register_toolkit_error_codes(&mut error_code_registry, &authority.issue("toolkit")?)?;

        let mut governed = self.governed.unwrap_or_default();

        // PG-05: Audit truth table
        if governed
            .audit_sink
            .as_ref()
            .is_some_and(|s| s.discards_records())
        {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            ));
        }
        let sink_present = governed.audit_sink.is_some();
        match self.explicit_audit {
            Some(apcore::entry::AuditDeclaration::Disabled) => {
                if sink_present {
                    return Err(ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "audit='disabled' conflicts with an explicitly configured audit_sink",
                    ));
                }
                governed.audit_disabled = true;
            }
            Some(apcore::entry::AuditDeclaration::Required) => {
                if !sink_present {
                    return Err(ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "audit='required' requires a real (non-discarding) audit_sink",
                    ));
                }
                governed.audit_disabled = false;
                governed.audit_failure_policy = apcore::audit::AuditFailurePolicy::FailClosed;
            }
            Some(apcore::entry::AuditDeclaration::BestEffort) => {
                if !sink_present {
                    return Err(ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "audit='best_effort' requires a real (non-discarding) audit_sink",
                    ));
                }
                governed.audit_disabled = false;
                governed.audit_failure_policy = apcore::audit::AuditFailurePolicy::FailOpen;
            }
            Some(apcore::entry::AuditDeclaration::Omitted) | None => {
                if !sink_present && !governed.audit_disabled {
                    // Zero-arg / omitted audit with no sink -> disabled (PG-01, PG-05)
                    governed.audit_disabled = true;
                } else if sink_present && governed.audit_disabled {
                    return Err(ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "audit_disabled=true conflicts with an explicitly configured audit_sink",
                    ));
                }
            }
        }

        // PG-04 & AP-02: Explicit ACL source conflict detection & fail-closed resolution
        let declared_acl_root = if configured_host {
            config
                .get_declared("acl.root")
                .and_then(serde_json::Value::as_str)
                .filter(|path| !path.trim().is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let mut auth_sources: Vec<&str> = Vec::new();
        if self.explicit_authorizer || (governed.authorizer.is_some() && !self.explicit_acl) {
            auth_sources.push("provider");
        }
        if self.explicit_acl {
            auth_sources.push("acl");
        }
        if declared_acl_root.is_some() {
            auth_sources.push("root");
        }
        if self.discover_acl {
            auth_sources.push("discovery");
        }
        if auth_sources.len() > 1 {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!(
                    "Conflicting authorization sources: {}",
                    auth_sources.join(", ")
                ),
            ));
        }

        if let Some(path) = declared_acl_root {
            if let Some(acl) = crate::config::ACL::discover(&config)? {
                governed.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
            } else {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Configured ACL path '{path}' has no policy file"),
                ));
            }
        } else if self.discover_acl {
            if let Some(acl) = crate::config::ACL::discover(&config)? {
                governed.authorizer = Some(Arc::new(crate::config::ACLAuthorizer::new(acl)));
            } else {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    "Explicit ACL discovery enabled but no valid ACL policy found",
                ));
            }
        }

        validate_and_sort_resources(&mut governed)?;
        validate_extension_dependencies(&governed)?;

        governed.local_zero_config = self
            .explicit_local_zero_config
            .unwrap_or_else(|| governed.authorizer.is_none());
        let authorizer = governed.authorizer.clone();
        let settings = compile_executor_settings(&config)?;
        let executor =
            Executor::in_memory_governed_with_settings(Arc::clone(&registry), governed, settings);

        let metrics = if self.disable_metrics {
            None
        } else {
            Some(Arc::new(MetricsCollector::new()))
        };
        if let Some(collector) = metrics.as_ref() {
            executor.add_outcome_observer(Arc::new(MetricsObserver::new(Arc::clone(collector))));
        }

        let declared_usage = configured_host
            && config
                .get_declared("sys_modules.usage.enabled")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
        let disable_usage = self.disable_usage.unwrap_or(!declared_usage);
        let usage = if disable_usage {
            None
        } else {
            Some(Arc::new(UsageCollector::new()))
        };
        if let Some(collector) = usage.as_ref() {
            executor.add_outcome_observer(Arc::new(UsageObserver::new((**collector).clone())));
        }

        let reloader = self
            .candidate_loader
            .map(|loader| Arc::new(ManagedReloader::new(Arc::clone(&registry), loader)));

        let executor = Arc::new(executor);

        let declared_sys_modules = configured_host
            && config
                .get_declared("sys_modules.enabled")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
        let should_register_sys_modules = self.register_sys_modules.unwrap_or(declared_sys_modules);
        let sys_modules = if should_register_sys_modules {
            let initial_config = EXECUTOR_SETTING_KEYS
                .iter()
                .chain(["project.version"].iter())
                .filter_map(|&key| config.get(key).map(|value| (key.to_owned(), value.clone())))
                .collect();
            let mut options = RegisterSysModulesOptions {
                initial_config,
                project_name: config
                    .get("project.name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                authorizer,
                metrics_collector: metrics.clone(),
                usage_collector: usage.clone(),
                include_control: Some(true),
                ..RegisterSysModulesOptions::default()
            };
            if let Some(reloader) = reloader.as_ref() {
                options.reloader = Some(Arc::new(ManagedReloaderOpsAdapter::new(Arc::clone(
                    reloader,
                ))) as Arc<dyn OpsReloadHandler>);
            }
            let settings_executor = Arc::clone(&executor);
            options.settings_cb = Some(Arc::new(move |path, value| {
                settings_executor.update_setting(path, value)
            }));
            register_sys_modules(&registry, options)?
        } else {
            Vec::new()
        };

        Ok(APCoreApp {
            registry,
            executor,
            error_code_registry,
            config,
            sys_modules,
            reloader,
            metrics,
            usage,
        })
    }
}

/// Convenience entry point mirroring `create_app` in the other SDKs.
///
/// # Errors
///
/// Propagates assembly failures from [`AppBuilder::build`].
pub fn create_app(builder: AppBuilder) -> Result<APCoreApp, ModuleError> {
    builder.build()
}

fn validate_and_sort_resources(
    governed: &mut apcore::governed::GovernedConfig,
) -> Result<(), ModuleError> {
    use std::collections::{HashMap, HashSet};

    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (idx, fac) in governed.resource_factories.iter().enumerate() {
        let key = fac.inject_key_name().to_string();
        if by_key.insert(key.clone(), idx).is_some() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Duplicate InjectKey '{key}' in ResourceFactories"),
            ));
        }
    }
    if let Some(uow) = &governed.unit_of_work_factory {
        let ukey = uow.inject_key_name();
        if by_key.contains_key(ukey) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Duplicate InjectKey '{ukey}' for UnitOfWorkFactory"),
            ));
        }
        if uow.depends_on().iter().any(|d| d == ukey) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Cyclic dependency on InjectKey '{ukey}' for UnitOfWorkFactory"),
            ));
        }
    }
    let mut visiting: HashSet<String> = HashSet::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut order: Vec<usize> = Vec::with_capacity(governed.resource_factories.len());

    fn dfs(
        key: &str,
        by_key: &HashMap<String, usize>,
        facs: &[Arc<dyn apcore::resources::ResourceFactory>],
        visiting: &mut HashSet<String>,
        visited: &mut HashSet<String>,
        order: &mut Vec<usize>,
    ) -> Result<(), ModuleError> {
        if visiting.contains(key) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Cyclic ResourceFactory dependency detected involving '{key}'"),
            ));
        }
        if visited.contains(key) {
            return Ok(());
        }
        let Some(&idx) = by_key.get(key) else {
            return Ok(());
        };
        visiting.insert(key.to_string());
        for dep in facs[idx].depends_on() {
            if by_key.contains_key(dep.as_str()) {
                dfs(dep, by_key, facs, visiting, visited, order)?;
            }
        }
        visiting.remove(key);
        visited.insert(key.to_string());
        order.push(idx);
        Ok(())
    }

    let keys: Vec<String> = governed
        .resource_factories
        .iter()
        .map(|f| f.inject_key_name().to_string())
        .collect();
    for key in &keys {
        dfs(
            key,
            &by_key,
            &governed.resource_factories,
            &mut visiting,
            &mut visited,
            &mut order,
        )?;
    }
    let original = std::mem::take(&mut governed.resource_factories);
    let mut slots: Vec<Option<Arc<dyn apcore::resources::ResourceFactory>>> =
        original.into_iter().map(Some).collect();
    governed.resource_factories = order.into_iter().filter_map(|i| slots[i].take()).collect();
    Ok(())
}

fn validate_extension_dependencies(
    governed: &apcore::governed::GovernedConfig,
) -> Result<(), ModuleError> {
    use std::collections::HashSet;
    let known: HashSet<&str> = governed
        .resource_factories
        .iter()
        .map(|f| f.inject_key_name())
        .collect();
    for fac in &governed.resource_factories {
        for dep in fac.depends_on() {
            if !known.contains(dep.as_str()) {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Missing ResourceFactory dependency '{dep}'"),
                ));
            }
        }
    }
    if let Some(uow) = &governed.unit_of_work_factory {
        for dep in uow.depends_on() {
            if !known.contains(dep.as_str()) {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Missing UnitOfWorkFactory dependency '{dep}'"),
                ));
            }
        }
    }
    Ok(())
}
