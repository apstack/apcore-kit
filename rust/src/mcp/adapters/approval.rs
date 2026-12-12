//! ElicitationApprovalHandler — uses MCP elicitation to request user approval
//! for destructive or sensitive tool executions.
//!
//! Also contains `StorageBackedApprovalHandler` — Phase B async approval handler
//! backed by a pluggable `ApprovalStore`.

use std::fmt;
use std::sync::Arc;

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification, GovernedApprovalHandler,
};
use apcore::errors::ModuleError;
use apcore::{Context, ElicitationResult, ErrorCode};
use async_trait::async_trait;
use futures::FutureExt;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::mcp::approval_store::{
    ApprovalPrincipal, ApprovalRecord, ApprovalScope, ApprovalStatus, ApprovalStore,
    ApprovalVerifier,
};
use crate::mcp::helpers::{ElicitAction, ElicitCallback, ElicitResult, MCP_ELICIT_CALL_ID_KEY};
use crate::mcp::server::elicit_registry::{self, SharedElicitCallback};

/// Handles user approval requests via MCP elicitation.
///
/// Implements the apcore [`ApprovalHandler`] contract by sending an elicitation
/// prompt to the MCP client and interpreting the response.
///
/// The Core request context supplies the primary elicitation handler. If it has
/// no handler, the adapter resolves the request-local MCP session callback and
/// then the constructor callback. Approval requests with no available callback
/// are rejected. Stateless MCP elicitation does not support polling.
pub struct ElicitationApprovalHandler {
    elicit: Option<ElicitCallback>,
}

impl ElicitationApprovalHandler {
    /// Create a new approval handler with an optional elicit callback.
    ///
    /// `None` is appropriate when the live request supplies the callback.
    /// The explicit callback is a fallback for older embeddings.
    pub fn new(elicit: Option<ElicitCallback>) -> Self {
        Self { elicit }
    }
    /// Resolve the session callback used by older embeddings. Release the
    /// context data lock before looking up the callback or awaiting it.
    async fn elicit_legacy(
        &self,
        context: &Context<serde_json::Value>,
        message: String,
    ) -> Result<ElicitResult, &'static str> {
        let call_id = context
            .data
            .read()
            .get(MCP_ELICIT_CALL_ID_KEY)
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        let session_callback: Option<SharedElicitCallback> =
            call_id.and_then(|id| elicit_registry::lookup(&id));
        let callback = session_callback
            .as_deref()
            .or(self.elicit.as_ref())
            .ok_or("No elicitation callback available")?;

        match std::panic::AssertUnwindSafe(async {
            callback(message, Some(approval_schema())).await
        })
        .catch_unwind()
        .await
        {
            Ok(Some(result)) => Ok(result),
            Ok(None) => Err("Elicitation returned no response"),
            Err(_) => Err("Elicitation request failed"),
        }
    }
}

impl fmt::Debug for ElicitationApprovalHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElicitationApprovalHandler")
            .field("has_elicit", &self.elicit.is_some())
            .finish()
    }
}

/// Build a rejected [`ApprovalResult`] with the given reason.
fn rejected(reason: &str) -> ApprovalResult {
    let mut result = ApprovalResult::default();
    result.status = "rejected".to_string();
    result.reason = Some(reason.to_string());
    result
}

/// Coerce an elicitation `approve` value to a decision.
///
/// [A-D-AP-5] The previous `as_bool().unwrap_or(true)` GRANTED approval for
/// any non-boolean — `null` from a blank boolean control, `0`, `""` — which is
/// the wrong direction on a fail-closed safety gate. Python coerces with
/// `bool(...)` and TypeScript with `Boolean(...)`, so this reproduces their
/// truthiness for every scalar shape where the two agree.
///
/// Arrays and objects are the one shape where the peers disagree
/// (`bool([]) is False` in Python, `Boolean([])` is `true` in JS), so they are
/// declined — the safe side of a divergence that cannot be matched either way.
fn approve_truthiness(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Null => false,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => false,
    }
}

/// Build an approved [`ApprovalResult`].
fn approved() -> ApprovalResult {
    let mut result = ApprovalResult::default();
    result.status = "approved".to_string();
    result
}

/// JSON Schema (MCP elicitation `requested_schema`) for a yes/no approval prompt.
///
/// A boolean gives form-rendering clients (Cursor, Codex, ...) a concrete control
/// to display; an empty schema is tolerated by minimal SDK clients but
/// ignored/rejected by form-rendering clients, so the request returns no response
/// and the gate fails closed.
fn approval_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "title": "Approval required",
        "properties": {
            "approve": {
                "type": "boolean",
                "title": "Approve this action?",
                "description": "Select yes to allow the operation to proceed."
            }
        },
        "required": ["approve"]
    })
}

#[async_trait]
impl ApprovalHandler for ElicitationApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        let Some(context) = request.context.as_ref() else {
            return Ok(rejected("No context available for elicitation"));
        };
        let message = format!(
            "Approval required for tool: {}\n\n{}\n\nArguments: {}",
            request.module_id,
            request.description.as_deref().unwrap_or(""),
            request.arguments,
        );

        let native_result =
            std::panic::AssertUnwindSafe(context.elicit(&message, approval_schema()))
                .catch_unwind()
                .await;
        let result = match native_result {
            Ok(Ok(Some(ElicitationResult::Accept { content }))) => ElicitResult {
                action: ElicitAction::Accept,
                content: Some(serde_json::Value::Object(content)),
            },
            Ok(Ok(Some(ElicitationResult::Decline))) => {
                return Ok(rejected("User action: decline"))
            }
            Ok(Ok(Some(ElicitationResult::Cancel))) => return Ok(rejected("User action: cancel")),
            Ok(Ok(None)) => match self.elicit_legacy(context, message).await {
                Ok(result) => result,
                Err(reason) => return Ok(rejected(reason)),
            },
            Ok(Err(error))
                if matches!(
                    error.code,
                    ErrorCode::ExecutionCancelled | ErrorCode::ModuleTimeout
                ) =>
            {
                return Err(error);
            }
            Ok(Err(_)) | Err(_) => return Ok(rejected("Elicitation request failed")),
        };

        match result.action {
            ElicitAction::Accept => {
                // Honor an explicit approve=false from the form; clients that
                // render no field send none, so accept itself means approval.
                let approve = result
                    .content
                    .as_ref()
                    .and_then(|c| c.get("approve"))
                    .map(approve_truthiness)
                    .unwrap_or(true);
                if approve {
                    Ok(approved())
                } else {
                    Ok(rejected("User declined approval"))
                }
            }
            ElicitAction::Decline => Ok(rejected("User action: decline")),
            ElicitAction::Cancel => Ok(rejected("User action: cancel")),
            // [D11-020] Python+TS treat any non-"accept" string as rejected.
            // Rust captures the raw string in Unknown(String) so the reason
            // can be surfaced, matching cross-language semantics. [D11-020]
            ElicitAction::Unknown(raw) => Ok(rejected(&format!("User action: {raw}"))),
        }
    }

    async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
        Ok(rejected("Phase B not supported via MCP elicitation"))
    }
}

// ── StorageBackedApprovalHandler ─────────────────────────────────────────────

pub(crate) const BACKGROUND_APPROVAL_CONTEXT_KEY: &str = "mcp.background_task";

/// Callback type for out-of-band approval notifications (audit_id, module_id, arguments).
pub type ApprovalNotifyCallback =
    Arc<dyn Fn(String, String, serde_json::Value) + Send + Sync + 'static>;

/// Phase B approval handler backed by a pluggable [`ApprovalStore`].
///
/// The public `audit_id` identifies the record for human resolution and status.
/// Only the pending result given to the caller carries the resume credential
/// in `approval_id`. Scoped resumption verifies and consumes it through the store.
pub struct StorageBackedApprovalHandler {
    store: Arc<dyn ApprovalStore>,
    notify_callback: Option<ApprovalNotifyCallback>,
    require_foreground: bool,
}

impl StorageBackedApprovalHandler {
    /// Create a new handler backed by the given store.
    pub fn new(store: Arc<dyn ApprovalStore>) -> Self {
        Self {
            store,
            notify_callback: None,
            require_foreground: false,
        }
    }

    /// Only the server-owned handler depends on MCP's private reply channel.
    pub(crate) fn for_tool_responses(mut self) -> Self {
        self.require_foreground = true;
        self
    }

    fn allows_foreground_scope(&self, request: &ApprovalRequest) -> bool {
        !self.require_foreground
            || crate::mcp::server::approval_bridge::is_foreground_approval(request)
    }

    /// Attach an optional notification callback.
    ///
    /// The callback receives `(audit_id, module_id, arguments)` and can
    /// be used to send an out-of-band notification (e.g. Slack, email).
    pub fn with_notify<F>(mut self, callback: F) -> Self
    where
        F: Fn(String, String, serde_json::Value) + Send + Sync + 'static,
    {
        self.notify_callback = Some(Arc::new(callback));
        self
    }

    /// Read a public approval record scoped to the current authenticated principal.
    pub async fn check_scoped_approval(
        &self,
        audit_id: &str,
        identity: Option<&apcore::Identity>,
    ) -> ApprovalResult {
        scoped_approval_status(self.store.as_ref(), audit_id, identity).await
    }
}

pub(crate) async fn scoped_approval_status(
    store: &dyn ApprovalStore,
    audit_id: &str,
    identity: Option<&apcore::Identity>,
) -> ApprovalResult {
    if !is_public_approval_id(audit_id) {
        return rejected("Approval record not found");
    }
    let record = match identity.and_then(apcore::Identity::authority_key) {
        Some(authority_key) => store.get_authority_result(audit_id, &authority_key).await,
        None => {
            let principal = identity.map(ApprovalPrincipal::from);
            store.get_scoped_result(audit_id, principal.as_ref()).await
        }
    };
    match record {
        Ok(Some(record)) => stored_result(&record, Some(audit_id)),
        Ok(None) => rejected("Approval record not found"),
        Err(_) => store_error(),
    }
}

pub(crate) fn is_public_approval_id(audit_id: &str) -> bool {
    audit_id.len() == 36
        && Uuid::parse_str(audit_id).is_ok_and(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.hyphenated().to_string() == audit_id
        })
}

impl fmt::Debug for StorageBackedApprovalHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageBackedApprovalHandler")
            .field("has_notify", &self.notify_callback.is_some())
            .finish()
    }
}

pub(crate) fn resume_audit_id(credential: &str) -> Option<&str> {
    let (audit_id, secret) = credential.split_once('.')?;
    (is_public_approval_id(audit_id) && secret.len() == 32 && Uuid::parse_str(secret).is_ok())
        .then_some(audit_id)
}

fn credential_verifier(credential: &str) -> ApprovalVerifier {
    Sha256::digest(credential.as_bytes()).into()
}

fn stored_result(record: &ApprovalRecord, audit_id: Option<&str>) -> ApprovalResult {
    let mut result = ApprovalResult::default();
    result.status = record.status.to_string();
    result.audit_id = audit_id.map(str::to_owned);
    result
}

fn store_error() -> ApprovalResult {
    tracing::error!("Approval store operation failed");
    rejected("internal store error")
}

fn is_background_call(request: &ApprovalRequest) -> bool {
    request.context.as_ref().is_some_and(|context| {
        context
            .data
            .read()
            .get(BACKGROUND_APPROVAL_CONTEXT_KEY)
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    })
}

#[async_trait]
impl ApprovalHandler for StorageBackedApprovalHandler {
    fn supports_final_scope(&self) -> bool {
        self.store.supports_scoped_approval()
    }

    fn supports_authority_scope(&self) -> bool {
        self.store.supports_authority_scope()
    }

    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        if is_background_call(request) {
            return Ok(rejected("Background tasks do not support Phase B approval"));
        }
        if !self.allows_foreground_scope(request) {
            return Ok(rejected("Phase B approval requires a direct MCP tool call"));
        }
        let audit_id = Uuid::new_v4().to_string();
        let credential = format!("{audit_id}.{}", Uuid::new_v4().simple());
        let verifier = credential_verifier(&credential);
        let scope = ApprovalScope::from(request);
        let saved = match request.authority_key() {
            Some(authority_key) => {
                self.store
                    .save_authority_pending(&audit_id, &verifier, &scope, &authority_key)
                    .await
            }
            None => {
                self.store
                    .save_scoped_pending(&audit_id, &verifier, &scope)
                    .await
            }
        };
        if saved.is_err() {
            return Ok(store_error());
        }

        if let Some(cb) = &self.notify_callback {
            cb(
                audit_id.clone(),
                request.module_id.clone(),
                request.arguments.clone(),
            );
        }

        crate::mcp::server::approval_bridge::record_pending_approval(
            request,
            &audit_id,
            &credential,
        );
        let mut result = ApprovalResult::default();
        result.status = "pending".to_string();
        result.approval_id = Some(credential);
        result.audit_id = Some(audit_id);
        Ok(result)
    }

    async fn check_approval(&self, audit_id: &str) -> Result<ApprovalResult, ModuleError> {
        if resume_audit_id(audit_id).is_some() {
            return Ok(rejected("Approval record not found"));
        }
        Ok(match self.store.get_legacy_result(audit_id).await {
            Ok(Some(record)) => {
                let public_id = Uuid::parse_str(audit_id).is_ok().then_some(audit_id);
                let mut result = stored_result(&record, public_id);
                if record.status == ApprovalStatus::Rejected {
                    result.reason = record.reason;
                }
                result
            }
            Ok(None) => rejected("Approval record not found"),
            Err(_) => store_error(),
        })
    }

    async fn check_approval_for_call(
        &self,
        credential: &str,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        if is_background_call(request) {
            return Ok(rejected("Background tasks do not support Phase B approval"));
        }
        if !self.allows_foreground_scope(request) {
            return Ok(rejected("Phase B approval requires a direct MCP tool call"));
        }
        let Some(audit_id) = resume_audit_id(credential) else {
            return Ok(rejected("Approval credential unavailable for this call"));
        };
        let verifier = credential_verifier(credential);
        let scope = ApprovalScope::from(request);
        let record = match request.authority_key() {
            Some(authority_key) => {
                self.store
                    .consume_authority_scoped(audit_id, &verifier, &scope, &authority_key)
                    .await
            }
            None => self.store.consume_scoped(audit_id, &verifier, &scope).await,
        };
        Ok(match record {
            Ok(Some(record)) => {
                let pending = record.status == ApprovalStatus::Pending;
                let mut result = stored_result(&record, Some(audit_id));
                if pending {
                    crate::mcp::server::approval_bridge::record_pending_approval(
                        request, audit_id, credential,
                    );
                    result.approval_id = Some(credential.to_owned());
                }
                result
            }
            Ok(None) => rejected("Approval credential unavailable for this call"),
            Err(_) => store_error(),
        })
    }
}

// ---------------------------------------------------------------------------
// Governed store-backed approval
// ---------------------------------------------------------------------------

/// Phase B approval handler implementing Core's governed approval contract.
///
/// Core's governed pipeline separates a read-only `verify_approval` from the
/// atomic `consume_approval`, and binds both to the final invocation snapshot.
/// This adapter keeps the same public audit id and resume credential as
/// [`StorageBackedApprovalHandler`], but answers those two calls from the
/// scoped store instead of resolving a fixed decision up front.
pub struct GovernedStorageBackedApprovalHandler {
    store: Arc<dyn ApprovalStore>,
    notify_callback: Option<ApprovalNotifyCallback>,
    last_issued: std::sync::Mutex<Option<String>>,
}

impl GovernedStorageBackedApprovalHandler {
    /// Create a governed handler backed by `store`.
    pub fn new(store: Arc<dyn ApprovalStore>) -> Self {
        Self {
            store,
            notify_callback: None,
            last_issued: std::sync::Mutex::new(None),
        }
    }

    /// Return the most recently issued pending resume credential.
    ///
    /// This is the host-side channel for delivering the opaque credential to
    /// the reviewer. The credential is never part of the public audit record.
    #[must_use]
    pub fn last_issued_credential(&self) -> Option<String> {
        self.last_issued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach an optional notification callback.
    ///
    /// The callback receives `(audit_id, module_id, arguments)` and can drive
    /// an out-of-band review channel (Slack, email, an admin console).
    pub fn with_notify<F>(mut self, callback: F) -> Self
    where
        F: Fn(String, String, serde_json::Value) + Send + Sync + 'static,
    {
        self.notify_callback = Some(Arc::new(callback));
        self
    }
}

impl fmt::Debug for GovernedStorageBackedApprovalHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GovernedStorageBackedApprovalHandler")
            .field("has_notify", &self.notify_callback.is_some())
            .finish()
    }
}

/// Rebuild the approval scope Core bound to the final invocation snapshot.
fn scope_from_binding(binding: &ApprovalBinding) -> ApprovalScope {
    let mut hasher = Sha256::new();
    hasher.update(b"apcore-final-scope-v1\0");
    hasher.update(
        serde_json::json!([binding.module_version, binding.canonical_args_digest]).to_string(),
    );
    let principal = binding
        .identity_projection
        .as_deref()
        .and_then(|projection| serde_json::from_str::<Vec<String>>(projection).ok())
        .and_then(|parts| {
            (parts.len() >= 2).then(|| ApprovalPrincipal {
                identity_type: parts[0].clone(),
                id: parts[1].clone(),
            })
        });
    ApprovalScope {
        module_id: binding.resolved_module_id.clone(),
        caller_id: binding.caller_id.clone(),
        principal,
        arguments_sha256: hasher.finalize().into(),
    }
}

fn invalid_verification(status: &str, reason: &str) -> ApprovalVerification {
    ApprovalVerification {
        valid: false,
        status: status.to_string(),
        reason: Some(reason.to_string()),
        approval_correlation_id: None,
    }
}

#[async_trait]
impl GovernedApprovalHandler for GovernedStorageBackedApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        if is_background_call(request) {
            return Ok(rejected("Background tasks do not support Phase B approval"));
        }
        if !self.store.supports_scoped_approval() {
            return Ok(rejected(
                "Scoped approval storage is required for governed approval",
            ));
        }
        let audit_id = Uuid::new_v4().to_string();
        let credential = format!("{audit_id}.{}", Uuid::new_v4().simple());
        *self
            .last_issued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(credential.clone());
        let verifier = credential_verifier(&credential);
        let scope = ApprovalScope::from(request);
        let saved = match request.authority_key() {
            Some(authority_key) => {
                self.store
                    .save_authority_pending(&audit_id, &verifier, &scope, &authority_key)
                    .await
            }
            None => {
                self.store
                    .save_scoped_pending(&audit_id, &verifier, &scope)
                    .await
            }
        };
        if saved.is_err() {
            return Ok(store_error());
        }

        if let Some(cb) = &self.notify_callback {
            cb(
                audit_id.clone(),
                request.module_id.clone(),
                request.arguments.clone(),
            );
        }

        crate::mcp::server::approval_bridge::record_pending_approval(
            request,
            &audit_id,
            &credential,
        );
        let mut result = ApprovalResult::default();
        result.status = "pending".to_string();
        result.approval_id = Some(credential);
        result.audit_id = Some(audit_id);
        Ok(result)
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        let Some(audit_id) = resume_audit_id(credential) else {
            return Ok(invalid_verification(
                "rejected",
                "Approval credential unavailable for this call",
            ));
        };
        let scope = scope_from_binding(binding);
        match self
            .store
            .get_scoped_result(audit_id, scope.principal.as_ref())
            .await
        {
            Ok(Some(record)) => Ok(match record.status {
                ApprovalStatus::Approved => ApprovalVerification {
                    valid: true,
                    status: "approved".to_string(),
                    reason: None,
                    approval_correlation_id: Some(audit_id.to_string()),
                },
                ApprovalStatus::Pending => {
                    invalid_verification("pending", "Approval is still pending")
                }
                ApprovalStatus::Rejected => invalid_verification(
                    "rejected",
                    record.reason.as_deref().unwrap_or("Approval rejected"),
                ),
            }),
            Ok(None) => Ok(invalid_verification(
                "rejected",
                "Approval record not found",
            )),
            Err(_) => Ok(invalid_verification("rejected", "internal store error")),
        }
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        let Some(audit_id) = resume_audit_id(credential) else {
            return Ok(ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("Approval credential unavailable for this call".to_string()),
                approval_correlation_id: None,
            });
        };
        let verifier = credential_verifier(credential);
        let scope = scope_from_binding(binding);
        match self.store.consume_scoped(audit_id, &verifier, &scope).await {
            Ok(Some(record)) if record.status == ApprovalStatus::Approved => {
                Ok(ApprovalConsumeResult {
                    consumed: true,
                    status: "approved".to_string(),
                    reason: None,
                    approval_correlation_id: Some(audit_id.to_string()),
                })
            }
            Ok(Some(record)) => Ok(ApprovalConsumeResult {
                consumed: false,
                status: record.status.to_string(),
                reason: record.reason,
                approval_correlation_id: Some(audit_id.to_string()),
            }),
            Ok(None) => Ok(ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("Approval credential unavailable for this call".to_string()),
                approval_correlation_id: Some(audit_id.to_string()),
            }),
            Err(_) => Ok(ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("internal store error".to_string()),
                approval_correlation_id: Some(audit_id.to_string()),
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
