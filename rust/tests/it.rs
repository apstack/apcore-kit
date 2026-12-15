//! Integration tests share one binary to reuse monomorphization and linking.
//!
//! Tests that mutate process-wide environment, and probes that launch their
//! own test executable by exact name, keep individual targets in Cargo.toml.
//!
//! Run one module with `cargo test --all-features --test it <module>`.

#[cfg(any(
    feature = "cli",
    feature = "runtime",
    feature = "config",
    all(feature = "a2a", feature = "openapi")
))]
fn trusted_executor(
    registry: impl Into<std::sync::Arc<apcore::Registry>>,
    settings: apcore::ExecutorSettings,
) -> apcore::Executor {
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(std::sync::Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(std::sync::Arc::new(apcore::InMemoryAuditSink::default()));
    apcore::Executor::in_memory_governed_with_settings(registry, governance, settings)
}

#[cfg(all(feature = "a2a", feature = "config"))]
fn remote_a2a_governance() -> apcore::GovernedConfig {
    let acl = apcore_kit::config::ACL::new(
        vec![apcore_kit::config::ACLRule::new(
            vec!["*".to_string()],
            vec!["*".to_string()],
            "allow",
        )],
        "deny",
        None,
    );
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(std::sync::Arc::new(apcore_kit::config::ACLAuthorizer::new(
        acl,
    )));
    governance.audit_sink = Some(std::sync::Arc::new(apcore::InMemoryAuditSink::default()));
    governance
}

#[cfg(all(feature = "a2a", feature = "config"))]
fn remote_a2a_config() -> apcore_kit::a2a::APCoreA2AConfig {
    apcore_kit::a2a::APCoreA2AConfig {
        governance: Some(remote_a2a_governance()),
        ..Default::default()
    }
}

#[cfg(all(feature = "a2a", feature = "config"))]
fn remote_a2a_executor(
    registry: impl Into<std::sync::Arc<apcore::Registry>>,
    settings: apcore::ExecutorSettings,
) -> apcore::Executor {
    apcore::Executor::in_memory_governed_with_settings(registry, remote_a2a_governance(), settings)
}

/// Explicitly authenticated in-process test clients for protocol fixtures
/// which do not exercise authentication themselves.
#[cfg(feature = "a2a")]
struct A2AFixtureAuthenticator;

#[cfg(feature = "a2a")]
#[async_trait::async_trait]
impl apcore_kit::a2a::Authenticator for A2AFixtureAuthenticator {
    async fn authenticate(
        &self,
        _: &std::collections::HashMap<String, String>,
    ) -> Option<apcore::Identity> {
        Some(apcore::Identity::new(
            "fixture-caller".into(),
            "test".into(),
            vec![],
            Default::default(),
        ))
    }

    fn security_schemes(&self) -> Option<serde_json::Value> {
        None
    }
}

#[cfg(feature = "a2a")]
async fn build_fixture_a2a_app(
    source: apcore_kit::a2a::BackendSource,
    config: apcore_kit::a2a::APCoreA2AConfig,
) -> Result<
    (
        axum::Router,
        apcore_kit::a2a::adapters::agent_card::AgentCard,
    ),
    apcore_kit::a2a::APCoreA2AError,
> {
    let auth = config.authenticator.is_none().then(|| {
        std::sync::Arc::new(A2AFixtureAuthenticator)
            as std::sync::Arc<dyn apcore_kit::a2a::Authenticator>
    });
    apcore_kit::a2a::build_app_with_auth(source, config, auth).await
}

#[cfg(feature = "a2a")]
fn fixture_a2a_config(registry: &apcore::Registry) -> apcore_kit::a2a::APCoreA2AConfig {
    let allowed = registry
        .list(None, None, None)
        .into_iter()
        .flat_map(|module_id| {
            [
                (None, module_id.clone()),
                (Some("@external".to_owned()), module_id),
            ]
        });
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(std::sync::Arc::new(apcore::StaticAllowlistAuthorizer::new(
        allowed,
    )));
    governance.audit_sink = Some(std::sync::Arc::new(apcore::InMemoryAuditSink::default()));
    apcore_kit::a2a::APCoreA2AConfig {
        governance: Some(governance),
        ..Default::default()
    }
}

#[cfg(any(feature = "a2a", feature = "mcp-host"))]
fn fixture_remote_entry(
    registry: std::sync::Arc<apcore::Registry>,
    executor: apcore::Executor,
) -> std::sync::Arc<apcore::entry::BoundEntry> {
    use apcore::entry::{
        compile_entry_scope, AuditDeclaration, BoundEntry, EntryAccessMode, EntrySpec,
    };

    let scope = compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Authorized,
        remote: true,
        audit: AuditDeclaration::Required,
        sink_present: true,
        has_provider: true,
        has_identity_source: true,
        ..Default::default()
    })
    .unwrap();
    let mut governance = executor.governed_config().unwrap().clone();
    governance.entry_scope = Some(scope.clone());
    let executor = executor.with_governed(governance);
    let entry = BoundEntry::new(
        registry,
        std::sync::Arc::new(executor),
        scope,
        Default::default(),
    );
    assert!(
        entry.remote_governance_ready(),
        "fixture must enforce remote entry scope"
    );
    std::sync::Arc::new(entry)
}

#[cfg(feature = "mcp")]
#[path = "mcp/common/mod.rs"]
mod mcp_common;
#[cfg(any(feature = "device-auth", feature = "http-proxy"))]
#[path = "toolkit/common/mod.rs"]
mod toolkit_common;

#[cfg(feature = "runtime")]
#[path = "w6_resilience.rs"]
mod w6_resilience;

#[cfg(feature = "app")]
#[path = "w7_app.rs"]
mod w7_app;

#[cfg(feature = "runtime")]
#[path = "runtime/async_tasks_spec.rs"]
mod runtime_async_tasks_spec;

#[cfg(feature = "runtime")]
#[path = "runtime/test_async_task.rs"]
mod runtime_test_async_task;

#[cfg(feature = "runtime")]
#[path = "runtime/test_async_task_hardening.rs"]
mod runtime_test_async_task_hardening;

#[cfg(feature = "runtime")]
#[path = "runtime/test_compute_delay_ms.rs"]
mod runtime_test_compute_delay_ms;

#[cfg(feature = "runtime")]
#[path = "runtime/test_retry_config_default.rs"]
mod runtime_test_retry_config_default;

#[cfg(feature = "runtime")]
#[path = "runtime/common.rs"]
mod runtime_fixture_common;

#[cfg(feature = "runtime")]
#[path = "runtime/async_task_cancellation_conformance.rs"]
mod runtime_async_task_cancellation_conformance;

#[cfg(feature = "runtime")]
#[path = "runtime/async_task_evolution_conformance.rs"]
mod runtime_async_task_evolution_conformance;

#[cfg(all(feature = "runtime", feature = "ops"))]
#[path = "runtime/event_naming_conformance.rs"]
mod runtime_event_naming_conformance;

#[cfg(feature = "runtime")]
#[path = "runtime/event_delivery_conformance.rs"]
mod runtime_event_delivery_conformance;

#[cfg(feature = "runtime")]
#[path = "runtime/middleware_hardening_conformance.rs"]
mod runtime_middleware_hardening_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/fixture_support.rs"]
mod toolkit_fixture_support;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_declarations.rs"]
mod toolkit_binding_declarations;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_errors_conformance.rs"]
mod toolkit_binding_errors_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_file_validation_conformance.rs"]
mod toolkit_binding_file_validation_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_schema_ref_scope_conformance.rs"]
mod toolkit_binding_schema_ref_scope_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_yaml_canonical_conformance.rs"]
mod toolkit_binding_yaml_canonical_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/id_map_from_config_conformance.rs"]
mod toolkit_id_map_from_config_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/multi_root_discovery_conformance.rs"]
mod toolkit_multi_root_discovery_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/openai_strict_compat_conformance.rs"]
mod toolkit_openai_strict_compat_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/annotation_conformance.rs"]
mod toolkit_annotation_conformance;

#[cfg(feature = "device-auth")]
#[path = "toolkit/auth_http_deadline.rs"]
mod toolkit_auth_http_deadline;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_pattern_conformance.rs"]
mod toolkit_binding_pattern_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_structure_conformance.rs"]
mod toolkit_binding_structure_conformance;

#[cfg(feature = "device-auth")]
#[path = "toolkit/device_auth_conformance.rs"]
mod toolkit_device_auth_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/display_resolve_conformance.rs"]
mod toolkit_display_resolve_conformance;

#[cfg(feature = "http-proxy")]
#[path = "toolkit/http_cancellation_timeout.rs"]
mod toolkit_http_cancellation_timeout;

#[cfg(feature = "http-proxy")]
#[path = "toolkit/openapi_proxy_edges.rs"]
mod toolkit_openapi_proxy_edges;

#[cfg(feature = "toolkit")]
#[path = "toolkit/openapi_scan_conformance.rs"]
mod toolkit_openapi_scan_conformance;

#[cfg(feature = "prometheus-server")]
#[path = "toolkit/prometheus_server.rs"]
mod toolkit_prometheus_server;

#[cfg(feature = "toolkit")]
#[path = "toolkit/public_api_integration.rs"]
mod toolkit_public_api_integration;

#[cfg(feature = "toolkit")]
#[path = "toolkit/ref_resolution_conformance.rs"]
mod toolkit_ref_resolution_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/scanner_verb_map_conformance.rs"]
mod toolkit_scanner_verb_map_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/tabular_conformance.rs"]
mod toolkit_tabular_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/view_model_conformance.rs"]
mod toolkit_view_model_conformance;

#[cfg(feature = "mcp-host")]
#[path = "mcp/acl_conformance.rs"]
mod mcp_acl_conformance;

#[cfg(feature = "mcp")]
#[path = "mcp/adapters_test.rs"]
mod mcp_adapters_test;

#[cfg(feature = "mcp")]
#[path = "mcp/auth_test.rs"]
mod mcp_auth_test;

#[cfg(feature = "mcp-host")]
#[path = "mcp/cli_integration.rs"]
mod mcp_cli_integration;

#[cfg(feature = "mcp-openai")]
#[path = "mcp/converters_test.rs"]
mod mcp_converters_test;

#[cfg(feature = "mcp")]
#[path = "mcp/explorer_test.rs"]
mod mcp_explorer_test;

#[cfg(feature = "mcp-host")]
#[path = "mcp/middleware_conformance.rs"]
mod mcp_middleware_conformance;

#[cfg(feature = "mcp-openai")]
#[path = "mcp/openai_tool_mapping_conformance.rs"]
mod mcp_openai_tool_mapping_conformance;

#[cfg(feature = "mcp-host")]
#[path = "mcp/openapi_backend_conformance.rs"]
mod mcp_openapi_backend_conformance;

#[cfg(feature = "mcp-host")]
#[path = "mcp/openapi_backend_module_ids.rs"]
mod mcp_openapi_backend_module_ids;

#[cfg(feature = "mcp-host")]
#[path = "mcp/openapi_backend_wiring.rs"]
mod mcp_openapi_backend_wiring;

#[cfg(feature = "mcp")]
#[path = "mcp/output_format_test.rs"]
mod mcp_output_format_test;

#[cfg(feature = "mcp")]
#[path = "mcp/public_surface_test.rs"]
mod mcp_public_surface_test;

#[cfg(feature = "mcp-host")]
#[path = "mcp/server_test.rs"]
mod mcp_server_test;

#[cfg(feature = "mcp-host")]
#[path = "mcp/system_surface_conformance.rs"]
mod mcp_system_surface_conformance;

#[cfg(feature = "mcp")]
#[path = "mcp/tool_mapping_conformance.rs"]
mod mcp_tool_mapping_conformance;

#[cfg(feature = "a2a")]
#[path = "a2a/client_integration.rs"]
mod a2a_client_integration;

#[cfg(feature = "a2a")]
#[path = "a2a/conformance.rs"]
mod a2a_conformance;

#[cfg(feature = "a2a-host")]
#[path = "a2a/integration.rs"]
mod a2a_integration;

#[cfg(all(feature = "a2a", feature = "openapi"))]
#[path = "a2a/openapi_backend_conformance.rs"]
mod a2a_openapi_backend_conformance;

#[cfg(feature = "a2a")]
#[path = "a2a/store_failures.rs"]
mod a2a_store_failures;

#[cfg(feature = "a2a")]
#[path = "a2a/zz_review_probe.rs"]
mod a2a_zz_review_probe;

#[cfg(feature = "cli-host")]
#[path = "cli/acl_argument_scoped_approval.rs"]
mod cli_acl_argument_scoped_approval;

#[cfg(feature = "cli-host")]
#[path = "cli/apcli_integration.rs"]
mod cli_apcli_integration;

#[cfg(feature = "cli-host")]
#[path = "cli/conformance_openapi_effective_hazards.rs"]
mod cli_conformance_openapi_effective_hazards;

#[cfg(feature = "cli")]
#[path = "cli/conformance_snake_case_kwargs.rs"]
mod cli_conformance_snake_case_kwargs;

#[cfg(feature = "cli")]
#[path = "cli/conformance_structured_flags.rs"]
mod cli_conformance_structured_flags;

#[cfg(feature = "cli-host")]
#[path = "cli/device_login.rs"]
mod cli_device_login;

#[cfg(feature = "cli")]
#[path = "cli/security/test_audit.rs"]
mod cli_test_audit;

#[cfg(feature = "cli-host")]
#[path = "cli/security/test_config_encryptor.rs"]
mod cli_test_config_encryptor;

#[cfg(feature = "cli")]
#[path = "cli/security/test_sandbox.rs"]
mod cli_test_sandbox;

#[cfg(feature = "cli-host")]
#[path = "cli/system_gating.rs"]
mod cli_system_gating;

#[cfg(feature = "cli-host")]
#[path = "cli/common/script_module.rs"]
mod cli_script_module;

#[cfg(feature = "cli-host")]
#[path = "cli/test_acl_cmd.rs"]
mod cli_test_acl_cmd;

#[cfg(feature = "cli")]
#[path = "cli/test_approval.rs"]
mod cli_test_approval;

#[cfg(feature = "cli-host")]
#[path = "cli/test_builtin_group.rs"]
mod cli_test_builtin_group;

#[cfg(feature = "cli")]
#[path = "cli/test_discovery.rs"]
mod cli_test_discovery;

#[cfg(feature = "cli")]
#[path = "cli/test_display_helpers.rs"]
mod cli_test_display_helpers;

#[cfg(feature = "cli-host")]
#[path = "cli/test_e2e.rs"]
mod cli_test_e2e;

#[cfg(feature = "cli-host")]
#[path = "cli/test_effective_openapi_proxy.rs"]
mod cli_test_effective_openapi_proxy;

#[cfg(feature = "cli")]
#[path = "cli/test_exposure.rs"]
mod cli_test_exposure;

#[cfg(feature = "cli-host")]
#[path = "cli/test_fs_discoverer.rs"]
mod cli_test_fs_discoverer;

#[cfg(feature = "cli-host")]
#[path = "cli/test_init_cmd.rs"]
mod cli_test_init_cmd;

#[cfg(feature = "cli-host")]
#[path = "cli/test_integration.rs"]
mod cli_test_integration;

#[cfg(feature = "cli-host")]
#[path = "cli/test_openapi_cmd.rs"]
mod cli_test_openapi_cmd;

#[cfg(feature = "cli")]
#[path = "cli/test_output.rs"]
mod cli_test_output;

#[cfg(feature = "cli")]
#[path = "cli/test_ref_resolver.rs"]
mod cli_test_ref_resolver;

#[cfg(feature = "cli")]
#[path = "cli/test_schema_parser.rs"]
mod cli_test_schema_parser;

#[cfg(feature = "cli")]
#[path = "cli/test_shell.rs"]
mod cli_test_shell;

#[cfg(feature = "cli")]
#[path = "cli/test_strategy.rs"]
mod cli_test_strategy;

#[cfg(feature = "cli-host")]
#[path = "cli/test_system_cmd.rs"]
mod cli_test_system_cmd;

#[cfg(feature = "cli")]
#[path = "cli/test_validate.rs"]
mod cli_test_validate;

// The Kit re-exports Core, so a project that depends only on this crate must be
// able to register a module through `apcore_kit::core` — with the macro's
// default `::apcore` path unavailable.
#[cfg(feature = "core-macros")]
#[path = "core_reexport.rs"]
mod core_reexport;

// ---------------------------------------------------------------------------
// Migrated `conformance/config` fixtures.
//
// Drivers adapted from Core's conformance suite. The stateful environment /
// namespace / working-directory drivers are separate test binaries (see
// Cargo.toml) because they mutate process-wide state and must not race the
// shared `it` binary.
// ---------------------------------------------------------------------------

#[path = "config/common.rs"]
mod config_fixture_common;

#[cfg(feature = "config")]
#[path = "config/acl_evaluation.rs"]
mod config_acl_evaluation;

#[cfg(feature = "config")]
#[path = "config/acl_argument_scoped_approval.rs"]
mod config_acl_argument_scoped_approval;

#[cfg(feature = "config")]
#[path = "config/acl_audit_delivery.rs"]
mod config_acl_audit_delivery;

#[cfg(feature = "config")]
#[path = "config/acl_effect_value_closure.rs"]
mod config_acl_effect_value_closure;

#[cfg(feature = "config")]
#[path = "config/acl_handler_error.rs"]
mod config_acl_handler_error;

#[cfg(feature = "config")]
#[path = "config/acl_pattern_arity.rs"]
mod config_acl_pattern_arity;

#[cfg(feature = "config")]
#[path = "config/acl_root_discovery.rs"]
mod config_acl_root_discovery;

#[cfg(feature = "config")]
#[path = "config/acl_rule_key_closure.rs"]
mod config_acl_rule_key_closure;

#[cfg(feature = "config")]
#[path = "config/config_defaults.rs"]
mod config_defaults;

#[cfg(feature = "config")]
#[path = "config/config_key_governance.rs"]
mod config_key_governance;
#[path = "config/schema_structure.rs"]
mod config_schema_structure;

#[cfg(feature = "config")]
#[path = "config/document_version_negotiation.rs"]
mod config_document_version_negotiation;

#[cfg(feature = "config")]
// Retired in 0.35 (tested private apcore::builtin_steps / apcore::pipeline::Step)
// #[path = "config/gate_step_configure.rs"]
// mod config_gate_step_configure;
#[cfg(feature = "config")]
#[path = "config/pipeline_configuration_error.rs"]
mod config_pipeline_configuration_error;

#[cfg(feature = "config")]
#[path = "config/pipeline_failfast_config.rs"]
mod config_pipeline_failfast;

#[cfg(feature = "config")]
#[path = "config/pipeline_section_wiring.rs"]
mod config_pipeline_section_wiring;

#[cfg(feature = "config")]
#[path = "config/redaction_config.rs"]
mod config_redaction;

#[cfg(feature = "app")]
#[path = "usage_contract_conformance.rs"]
mod usage_contract_conformance;

#[cfg(feature = "ops")]
#[path = "usage_exporter_conformance.rs"]
mod usage_exporter_conformance;

#[cfg(feature = "ops")]
#[path = "system_modules_hardening_conformance.rs"]
mod system_modules_hardening_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/remote_routing_conformance.rs"]
mod toolkit_remote_routing_conformance;

#[cfg(feature = "toolkit")]
#[path = "toolkit/skill_sync_conformance.rs"]
mod toolkit_skill_sync_conformance;

#[cfg(feature = "mcp")]
#[path = "mcp/schema_and_redaction_conformance.rs"]
mod mcp_schema_and_redaction_conformance;

#[cfg(feature = "mcp")]
#[path = "mcp/input_contract_conformance.rs"]
mod mcp_input_contract_conformance;

#[cfg(feature = "cli-host")]
#[path = "cli/cli_parity_conformance.rs"]
mod cli_parity_conformance;

#[cfg(feature = "mcp")]
#[path = "mcp/request_cancellation_conformance.rs"]
mod mcp_request_cancellation_conformance;

#[cfg(feature = "config")]
#[path = "config/acl_system_spec.rs"]
mod config_acl_system_spec;

#[cfg(feature = "config")]
#[path = "config/test_acl.rs"]
mod config_test_acl;

#[cfg(feature = "config")]
// Retired in 0.35 (tested private apcore::builtin_steps / apcore::pipeline::PipelineContext)
// #[path = "config/test_acl_argument_approval.rs"]
// mod config_test_acl_argument_approval;
#[cfg(feature = "config")]
#[path = "config/test_acl_audit_delivery.rs"]
mod config_test_acl_audit_delivery;

#[cfg(feature = "config")]
#[path = "config/test_acl_conditions.rs"]
mod config_test_acl_conditions;

#[cfg(feature = "config")]
#[path = "config/test_acl_panic_boundary.rs"]
mod config_test_acl_panic_boundary;

#[cfg(feature = "config")]
#[path = "config/test_acl_pattern_arity.rs"]
mod config_test_acl_pattern_arity;

#[cfg(feature = "config")]
#[path = "config/test_acl_sync_handler_error.rs"]
mod config_test_acl_sync_handler_error;

#[cfg(feature = "config")]
#[path = "config/test_acl_unevaluable_conditions.rs"]
mod config_test_acl_unevaluable_conditions;

#[cfg(feature = "config")]
#[path = "config/test_executor_async_acl_path.rs"]
mod config_test_executor_async_acl_path;

#[cfg(feature = "config")]
#[path = "config/acl_sync_parity.rs"]
mod config_acl_sync_parity;

#[cfg(feature = "ops")]
#[path = "test_usage_hourly_padding.rs"]
mod test_usage_hourly_padding;

#[cfg(feature = "ops")]
#[path = "test_usage_period_contract.rs"]
mod test_usage_period_contract;

#[cfg(feature = "ops")]
#[path = "test_reload_dependents_deprecation.rs"]
mod test_reload_dependents_deprecation;

#[cfg(all(unix, feature = "toolkit"))]
#[path = "toolkit/test_scanner_symlink_confinement.rs"]
mod toolkit_test_scanner_symlink_confinement;

#[cfg(all(feature = "toolkit", feature = "config"))]
#[path = "toolkit/test_extensions_ignore_patterns.rs"]
mod toolkit_test_extensions_ignore_patterns;

#[cfg(feature = "toolkit")]
#[path = "toolkit/discovery_regressions.rs"]
mod toolkit_discovery_regressions;

#[cfg(feature = "toolkit")]
#[path = "toolkit/schema_loader_regressions.rs"]
mod toolkit_schema_loader_regressions;

#[cfg(feature = "toolkit")]
#[path = "toolkit/schema_ref_fallback.rs"]
mod toolkit_schema_ref_fallback;

#[cfg(feature = "toolkit")]
#[path = "toolkit/schema_file_ref_regressions.rs"]
mod toolkit_schema_file_ref_regressions;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_registration.rs"]
mod toolkit_binding_registration;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_openai_strict.rs"]
mod toolkit_binding_openai_strict;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_strict_diagnostics.rs"]
mod toolkit_binding_strict_diagnostics;

#[cfg(feature = "toolkit")]
#[path = "toolkit/binding_annotation_registration.rs"]
mod toolkit_binding_annotation_registration;

#[cfg(feature = "ops")]
#[path = "ops/test_context_logger_schema.rs"]
mod test_context_logger_schema;

#[cfg(feature = "ops")]
#[path = "ops/test_obs_logging_middleware_redaction.rs"]
mod test_obs_logging_middleware_redaction;

#[cfg(all(feature = "ops", feature = "runtime"))]
#[path = "ops/test_logging_middleware_redaction.rs"]
mod test_logging_middleware_redaction;
