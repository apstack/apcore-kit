//! ElicitationApprovalHandler — uses MCP elicitation to request user approval
//! for destructive or sensitive tool executions.
//!
//! Also contains `GovernedStorageBackedApprovalHandler`, the Phase B approval handler
//! backed by a pluggable `ApprovalStore`.

use std::fmt;
use std::sync::Arc;

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification,
};
use apcore::errors::ModuleError;
use apcore::{
    ApprovalAuditCoordinator, ApprovalAuditGateState, AuditGateConfirmResult, Context,
    ElicitationResult, ErrorCode,
};
use async_trait::async_trait;
use futures::FutureExt;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::mcp::approval_store::{
    ApprovalPrincipal, ApprovalRecord, ApprovalStore, ApprovalVerifier,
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

impl ElicitationApprovalHandler {
    pub async fn request_approval(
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
}

#[async_trait]
impl ApprovalHandler for ElicitationApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        ElicitationApprovalHandler::request_approval(self, request).await
    }

    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: false,
            status: "mismatch".into(),
            reason: None,
            approval_correlation_id: None,
        })
    }

    async fn consume_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: false,
            status: "mismatch".into(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

// ── StorageBackedApprovalHandler ─────────────────────────────────────────────

pub(crate) const BACKGROUND_APPROVAL_CONTEXT_KEY: &str = "mcp.background_task";

/// Callback type for out-of-band approval notifications (audit_id, module_id, arguments).
pub type ApprovalNotifyCallback =
    Arc<dyn Fn(String, String, serde_json::Value) + Send + Sync + 'static>;

type ApprovalCredentialDelivery = Arc<dyn Fn(&str, &str) + Send + Sync + 'static>;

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

/// A Phase B approval handler which verifies and consumes credentials using
/// the exact invocation binding prepared by the governed Executor.
pub struct GovernedStorageBackedApprovalHandler {
    store: Arc<dyn ApprovalStore>,
    notify_callback: Option<ApprovalNotifyCallback>,
    credential_delivery: Option<ApprovalCredentialDelivery>,
    require_foreground: bool,
}

impl GovernedStorageBackedApprovalHandler {
    /// Create a governed handler backed by `store`.
    pub fn new(store: Arc<dyn ApprovalStore>) -> Self {
        Self {
            store,
            notify_callback: None,
            credential_delivery: None,
            require_foreground: false,
        }
    }

    /// Deliver each persisted resume credential to a trusted host channel.
    ///
    /// The callback receives the public audit ID and the confidential credential.
    /// Keep this callback separate from status, logging, and audit callbacks.
    pub fn with_credential_delivery<F>(mut self, callback: F) -> Self
    where
        F: Fn(&str, &str) + Send + Sync + 'static,
    {
        self.credential_delivery = Some(Arc::new(callback));
        self
    }

    /// Return resume credentials only to foreground MCP tool requests.
    #[must_use]
    pub fn for_tool_responses(mut self) -> Self {
        self.require_foreground = true;
        self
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
            .field(
                "has_credential_delivery",
                &self.credential_delivery.is_some(),
            )
            .finish()
    }
}

#[async_trait]
impl ApprovalAuditCoordinator for GovernedStorageBackedApprovalHandler {
    async fn confirm_approval_audit(
        &self,
        correlation_id: &str,
        attempt_id: &str,
        audit_id: &str,
        receipt: Option<&str>,
    ) -> Result<AuditGateConfirmResult, ModuleError> {
        let confirmed = self
            .store
            .confirm_governed_audit(correlation_id, attempt_id, audit_id, receipt)
            .await
            .unwrap_or(false);
        Ok(AuditGateConfirmResult {
            confirmed,
            gate_state: if confirmed {
                ApprovalAuditGateState::Confirmed
            } else {
                ApprovalAuditGateState::Failed
            },
            reason: None,
        })
    }
}

#[async_trait]
impl ApprovalHandler for GovernedStorageBackedApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        if is_background_call(request) {
            return Ok(rejected("Background tasks do not support Phase B approval"));
        }
        if self.require_foreground
            && !crate::mcp::server::approval_bridge::is_foreground_approval(request)
        {
            return Ok(rejected("Phase B approval requires a direct MCP tool call"));
        }
        let Some(binding) = &request.binding else {
            return Ok(rejected(
                "An exact invocation binding is required for governed approval",
            ));
        };
        if !self.store.supports_governed_approval() {
            return Ok(rejected("Governed approval storage is required"));
        }
        let audit_id = Uuid::new_v4().to_string();
        let credential = format!("{audit_id}.{}", Uuid::new_v4().simple());
        let verifier = credential_verifier(&credential);
        let principal = request
            .context
            .as_ref()
            .and_then(|context| context.identity.as_ref())
            .map(ApprovalPrincipal::from);
        let audit_attempt_id = if request.audit_required {
            let Some(attempt_id) = request.attempt_id.as_deref() else {
                return Ok(rejected("Approval audit requires an attempt identifier"));
            };
            Some(attempt_id)
        } else {
            None
        };
        if self
            .store
            .save_governed_with_audit(
                &audit_id,
                &verifier,
                binding,
                principal.as_ref(),
                request.authority_key().as_deref(),
                audit_attempt_id,
            )
            .await
            .is_err()
        {
            return Ok(store_error());
        }

        if let Some(deliver) = &self.credential_delivery {
            deliver(&audit_id, &credential);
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
        let audit_id = resume_audit_id(credential);
        let valid = match audit_id {
            Some(id) => self
                .store
                .verify_governed(id, &credential_verifier(credential), binding)
                .await
                .unwrap_or(false),
            None => false,
        };
        Ok(ApprovalVerification {
            valid,
            status: if valid { "approved" } else { "mismatch" }.into(),
            reason: None,
            approval_correlation_id: audit_id.filter(|_| valid).map(str::to_owned),
        })
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        let audit_id = resume_audit_id(credential);
        let consumed = match audit_id {
            Some(id) => self
                .store
                .consume_governed(id, &credential_verifier(credential), binding)
                .await
                .map_err(|_| {
                    ModuleError::new(
                        ErrorCode::ApprovalDenied,
                        "Approval store could not confirm consumption",
                    )
                })?,
            None => false,
        };
        Ok(ApprovalConsumeResult {
            consumed,
            status: if consumed { "consumed" } else { "mismatch" }.into(),
            reason: None,
            approval_correlation_id: audit_id.filter(|_| consumed).map(str::to_owned),
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
