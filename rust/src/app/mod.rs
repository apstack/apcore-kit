//! APCore Kit `app` host composition layer.
//!
//! Explicitly composes Core (`apcore`) with the optional Kit host layers
//! (`config`, `runtime`, `ops`, `toolkit`) without introducing any
//! `config <-> runtime` or `ops <-> toolkit` dependency edge, and without
//! importing a caller surface (`mcp`, `a2a`, `cli`, `packs`).

#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::sync::Arc;

use apcore::errors::{ErrorCodeRegistry, ModuleError};
use apcore::executor::Executor;
use apcore::perception::{UsageCollector, UsageMiddleware};
use apcore::registry::Registry;
use async_trait::async_trait;

use crate::config::{
    compile_pipeline_config, Config, MiddlewareFactoryRegistry, PipelineCompileOptions,
};
use crate::ops::sys_modules::{register_sys_modules, OpsReloadHandler, RegisterSysModulesOptions};
use crate::ops::{MetricsCollector, MetricsMiddleware};
use crate::runtime::{builtin_middleware_factories, ManagedReloader};
use crate::toolkit::register_toolkit_error_codes;

/// Register `runtime`'s dependency-free middleware factory callbacks into a
/// host-supplied `config::MiddlewareFactoryRegistry`.
pub fn register_builtin_middleware_factories(registry: &mut MiddlewareFactoryRegistry) {
    for (name, factory) in builtin_middleware_factories() {
        let _ = registry.register(name, factory);
    }
}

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
        use crate::runtime::ModuleReloader;

        self.reloader
            .reload(module_id, None, timeout_ms)
            .await
            .map(|_| ())
            .map_err(|error: ModuleError| error.to_string())
    }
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
    approval_handler: Option<Box<dyn apcore::approval::ApprovalHandler>>,
    candidate_loader: Option<crate::runtime::CandidateLoader>,
    disable_metrics: bool,
    disable_usage: bool,
    register_sys_modules: bool,
}

impl AppBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            register_sys_modules: true,
            ..Self::default()
        }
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
        self
    }

    /// Install the official Kit ACL rule engine through `ACLAuthorizer`.
    #[must_use]
    pub fn with_acl(self, acl: crate::config::ACL) -> Self {
        self.with_authorizer(Arc::new(crate::config::ACLAuthorizer::new(acl)))
    }

    /// Install the governed-mode audit sink.
    ///
    /// Governed assembly fails closed without one, so a host using
    /// [`Self::with_authorizer`] or [`Self::with_acl`] must supply a sink or
    /// explicitly choose a fail-open policy.
    #[must_use]
    pub fn with_audit_sink(mut self, sink: Arc<dyn apcore::audit::AuditSink>) -> Self {
        let mut governed = self.governed.take().unwrap_or_default();
        governed.audit_sink = Some(sink);
        self.governed = Some(governed);
        self
    }

    #[must_use]
    pub fn with_approval_handler(
        mut self,
        handler: Box<dyn apcore::approval::ApprovalHandler>,
    ) -> Self {
        self.approval_handler = Some(handler);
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
        self.disable_usage = !enabled;
        self
    }

    #[must_use]
    pub fn with_sys_modules(mut self, enabled: bool) -> Self {
        self.register_sys_modules = enabled;
        self
    }

    /// Assemble the application.
    ///
    /// # Errors
    ///
    /// Returns a [`ModuleError`] when error-code registration, pipeline
    /// compilation, or system-module registration fails.
    pub fn build(self) -> Result<APCoreApp, ModuleError> {
        let registry = self.registry.unwrap_or_else(|| Arc::new(Registry::new()));
        let config = self.config.unwrap_or_else(|| Arc::new(Config::default()));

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

        // Middleware factory registry: runtime callbacks registered by `app`,
        // never by `config` or `runtime` themselves.
        let mut middleware_registry = MiddlewareFactoryRegistry::new();
        register_builtin_middleware_factories(&mut middleware_registry);

        let mut executor = Executor::new_default(Arc::clone(&registry));
        if let Some(governed) = self.governed {
            executor = executor.with_governed(governed);
        }
        if let Some(handler) = self.approval_handler {
            executor.set_approval_handler(handler);
        }

        let metrics = if self.disable_metrics {
            None
        } else {
            Some(Arc::new(MetricsCollector::new()))
        };
        if let Some(collector) = metrics.as_ref() {
            executor
                .use_middleware(Box::new(MetricsMiddleware::new(Arc::clone(collector), 500)))?;
        }

        let usage = if self.disable_usage {
            None
        } else {
            Some(Arc::new(UsageCollector::new(60_000, None)))
        };
        if let Some(collector) = usage.as_ref() {
            executor.use_middleware(Box::new(UsageMiddleware::new(Arc::clone(collector), None)))?;
        }

        let reloader = self
            .candidate_loader
            .map(|loader| Arc::new(ManagedReloader::new(Arc::clone(&registry), loader)));

        let executor = Arc::new(executor);

        let sys_modules = if self.register_sys_modules {
            let mut options = RegisterSysModulesOptions {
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

        // Pipeline compilation is intentional here: an invalid declarative
        // pipeline must fail host assembly even when an Executor is prebuilt.
        let pipeline = config.get("mcp.pipeline");
        if pipeline.is_some() {
            let options = PipelineCompileOptions {
                governed: true,
                ..PipelineCompileOptions::default()
            };
            let _ = compile_pipeline_config(pipeline, options)?;
        }

        let _ = middleware_registry;
        let _: HashMap<String, String> = HashMap::new();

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
