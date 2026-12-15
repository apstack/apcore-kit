//! Bind a convenience host Executor to one authorized network entry.

use std::sync::Arc;

use apcore::entry::{
    compile_entry_scope, AuditDeclaration, BoundEntry, EntryAccessMode, EntrySpec,
};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::{Executor, Registry};

/// The transport has already installed a mandatory caller authenticator.
pub(crate) fn bind_authorized_executor(
    executor: Executor,
    registry: Arc<Registry>,
    entry_id: &str,
) -> Result<Arc<BoundEntry>, ModuleError> {
    let mut governance = executor
        .governed_config()
        .expect("Executor always has a governed configuration")
        .clone();
    let scope = if let Some(scope) = &governance.entry_scope {
        scope.clone()
    } else {
        if !executor.remote_governance_ready() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "network serving requires a non-permissive Authorizer and fail-closed AuditSink",
            ));
        }
        let scope = compile_entry_scope(&EntrySpec {
            mode: EntryAccessMode::Authorized,
            remote: true,
            entry_id: Some(entry_id.to_owned()),
            audit: AuditDeclaration::Required,
            sink_present: true,
            has_provider: true,
            has_identity_source: true,
            ..EntrySpec::default()
        })?;
        governance.entry_scope = Some(scope.clone());
        scope
    };
    let bound = BoundEntry::new(
        registry,
        Arc::new(executor.with_governed(governance)),
        scope,
        Default::default(),
    );
    if !supports_network_entry(&bound) {
        return Err(ModuleError::new(
            ErrorCode::official("CONFIG_INVALID"),
            "network serving requires a live Authorized or HostManaged BoundEntry",
        ));
    }
    Ok(Arc::new(bound))
}

/// These transports require verified callers. Public mode also needs
/// explicit transport budgets and public projection, which they do not provide.
pub(crate) fn supports_network_entry(entry: &BoundEntry) -> bool {
    entry.remote_governance_ready()
        && matches!(
            entry.scope().mode,
            EntryAccessMode::Authorized | EntryAccessMode::HostManaged
        )
}

/// Match Core's trusted partition extraction, without accepting its local
/// single-tenant fallback in a multi-tenant transport.
pub(crate) fn has_trusted_partition(identity: &apcore::Identity) -> bool {
    ["partition_id", "tenant_id"].iter().any(|key| {
        identity
            .attrs()
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| !id.trim().is_empty())
    })
}
