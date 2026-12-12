//! ApprovalBridge: exposes __apcore_approval_check as an MCP meta-tool.
//!
//! Symmetric with AsyncTaskBridge.

use apcore::approval::{ApprovalHandler, ApprovalRequest, ApprovalResult};
use apcore::context::SharedData;
use apcore::{ErrorCode, Identity, ModuleError};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;

use crate::mcp::adapters::approval::{
    is_public_approval_id, resume_audit_id, scoped_approval_status,
};
use crate::mcp::approval_store::ApprovalStore;
use crate::mcp::server::types::Tool;

pub const APPROVAL_META_TOOL_NAMES: &[&str] = &["__apcore_approval_check"];

struct PendingApproval {
    audit_id: String,
    credential: String,
}

struct ApprovalReply {
    pending: Option<PendingApproval>,
    confirmed: bool,
}

struct ForegroundCall {
    module_id: String,
    data: SharedData,
}

tokio::task_local! {
    static APPROVAL_REPLY: RefCell<ApprovalReply>;
    static FOREGROUND_CALL: ForegroundCall;
}

/// Capture the pending decision separately from ordinary result content and errors.
pub(crate) async fn capture_pending_approval<T>(
    operation: impl Future<Output = T>,
) -> (T, Option<Value>) {
    APPROVAL_REPLY
        .scope(
            RefCell::new(ApprovalReply {
                pending: None,
                confirmed: false,
            }),
            async {
                let result = operation.await;
                let metadata = APPROVAL_REPLY.with(|reply| {
                    let mut reply = reply.borrow_mut();
                    let approval = reply.pending.take()?;
                    reply.confirmed.then(|| {
                    json!({"approvalId": approval.audit_id, "resumeToken": approval.credential})
                })
                });
                (result, metadata)
            },
        )
        .await
}

pub(crate) fn has_tool_response_context() -> bool {
    APPROVAL_REPLY.try_with(|_| ()).is_ok()
}

pub(crate) async fn run_foreground_approval<T>(
    module_id: &str,
    context: &apcore::Context<Value>,
    operation: impl Future<Output = T>,
) -> T {
    if !has_tool_response_context() {
        return operation.await;
    }
    FOREGROUND_CALL
        .scope(
            ForegroundCall {
                module_id: module_id.to_owned(),
                data: Arc::clone(&context.data),
            },
            operation,
        )
        .await
}

pub(crate) fn is_foreground_approval(request: &ApprovalRequest) -> bool {
    request.caller_id.is_none()
        && FOREGROUND_CALL
            .try_with(|call| {
                call.module_id == request.module_id
                    && request
                        .context
                        .as_ref()
                        .is_some_and(|context| Arc::ptr_eq(&call.data, &context.data))
            })
            .unwrap_or(false)
}

pub(crate) fn record_pending_approval(request: &ApprovalRequest, audit_id: &str, credential: &str) {
    if is_foreground_approval(request) {
        let _ = APPROVAL_REPLY.try_with(|reply| {
            reply.borrow_mut().pending = Some(PendingApproval {
                audit_id: audit_id.to_owned(),
                credential: credential.to_owned(),
            });
        });
    }
}

pub(crate) fn safe_execution_message(error: &ModuleError) -> String {
    if error.code != ErrorCode::ApprovalPending {
        return error.to_string();
    }
    let _ = APPROVAL_REPLY.try_with(|reply| {
        let mut reply = reply.borrow_mut();
        reply.confirmed = reply.pending.as_ref().is_some_and(|pending| {
            error.details.get("audit_id").and_then(Value::as_str) == Some(&pending.audit_id)
        });
    });
    "APPROVAL_PENDING: Approval is pending".to_string()
}

pub struct ApprovalBridge {
    handler: Option<Arc<dyn ApprovalHandler>>,
    store: Option<Arc<dyn ApprovalStore>>,
}

impl ApprovalBridge {
    pub fn new(handler: Arc<dyn ApprovalHandler>) -> Self {
        Self {
            handler: Some(handler),
            store: None,
        }
    }

    pub(crate) fn from_store(store: Arc<dyn ApprovalStore>) -> Self {
        Self {
            handler: None,
            store: Some(store),
        }
    }

    pub(crate) fn supports_scoped_approval(&self) -> bool {
        self.store.is_some()
    }

    pub(crate) async fn check_wire_status(
        &self,
        arguments: &Value,
        identity: Option<&Identity>,
    ) -> (Value, bool) {
        let Some(audit_id) = arguments
            .get("approval_id")
            .and_then(Value::as_str)
            .filter(|id| is_public_approval_id(id))
        else {
            return (json!({"error": "A public approval_id is required"}), true);
        };
        let Some(store) = &self.store else {
            return (
                json!({"error": "Scoped approval status is unavailable"}),
                true,
            );
        };
        let result = scoped_approval_status(store.as_ref(), audit_id, identity).await;
        (
            json!({"approval_id": audit_id, "status": result.status}),
            false,
        )
    }

    pub fn is_meta_tool(name: &str) -> bool {
        APPROVAL_META_TOOL_NAMES.contains(&name)
    }

    pub fn build_meta_tools() -> Vec<Tool> {
        vec![Tool {
            output_schema: None,
            name: "__apcore_approval_check".to_string(),
            description: "Poll the status of a pending approval request. Returns \
                {approval_id, status}. status is 'pending', 'approved', or 'rejected'. \
                When 'approved', retry the original tool call with its private resumeToken \
                in _meta.approvalId."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "approval_id": {
                        "type": "string",
                        "description": "The public approvalId from _meta.apcore.approval"
                    }
                },
                "required": ["approval_id"],
                "additionalProperties": false
            }),
            annotations: None,
            meta: Some(json!({ "reserved": true })),
        }]
    }

    pub async fn handle_meta_tool(&self, name: &str, arguments: &Value) -> (Value, bool) {
        if name == "__apcore_approval_check" {
            self.handle_check(arguments).await
        } else {
            (
                json!({"error": format!("Unknown approval meta-tool: {name}")}),
                true,
            )
        }
    }

    async fn handle_check(&self, args: &Value) -> (Value, bool) {
        let approval_id = match args.get("approval_id").and_then(|v| v.as_str()) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => {
                return (
                    json!({"error": "approval_id is required", "is_error": true}),
                    true,
                )
            }
        };
        if resume_audit_id(&approval_id).is_some() {
            return (json!({"error": "Approval record not found"}), true);
        }

        let Some(handler) = &self.handler else {
            return (
                json!({"error": "Scoped approval status is unavailable"}),
                true,
            );
        };
        let result: ApprovalResult = match handler.check_approval(&approval_id).await {
            Ok(r) => r,
            Err(_) => {
                return (
                    json!({"error": "Approval status is unavailable", "is_error": true}),
                    true,
                )
            }
        };

        let mut payload = json!({
            "approval_id": approval_id,
            "status": result.status,
        });
        if let Some(r) = result.reason {
            payload["reason"] = json!(r);
        }
        (payload, false)
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use apcore::approval::{ApprovalHandler, ApprovalRequest, ApprovalResult};
    use apcore::errors::ModuleError;
    use async_trait::async_trait;
    use serde_json::json;

    // ── Stub handler for testing ─────────────────────────────────────────────

    #[derive(Debug)]
    struct StubApprovalHandler {
        status: String,
        reason: Option<String>,
    }

    impl StubApprovalHandler {
        fn new(status: &str, reason: Option<&str>) -> Arc<Self> {
            Arc::new(Self {
                status: status.to_string(),
                reason: reason.map(|s| s.to_string()),
            })
        }
    }

    #[async_trait]
    impl ApprovalHandler for StubApprovalHandler {
        async fn request_approval(
            &self,
            _request: &ApprovalRequest,
        ) -> Result<ApprovalResult, ModuleError> {
            let mut result = ApprovalResult::default();
            result.status = self.status.clone();
            result.reason = self.reason.clone();
            Ok(result)
        }

        async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
            let mut result = ApprovalResult::default();
            result.status = self.status.clone();
            result.reason = self.reason.clone();
            Ok(result)
        }
    }

    // ── Tests ─────────────────────────────────────────────────────────────────

    #[test]
    fn is_meta_tool_returns_true_for_approval_check() {
        assert!(ApprovalBridge::is_meta_tool("__apcore_approval_check"));
    }

    #[test]
    fn is_meta_tool_returns_false_for_other_names() {
        assert!(!ApprovalBridge::is_meta_tool("__apcore_task_submit"));
        assert!(!ApprovalBridge::is_meta_tool("math.add"));
        assert!(!ApprovalBridge::is_meta_tool(""));
    }

    #[test]
    fn build_meta_tools_returns_correct_schema() {
        let tools = ApprovalBridge::build_meta_tools();
        assert_eq!(tools.len(), 1);
        let tool = &tools[0];
        assert_eq!(tool.name, "__apcore_approval_check");
        assert_eq!(tool.input_schema["type"], "object");

        // Verify required fields
        let required = tool.input_schema["required"].as_array().unwrap();
        assert!(required.iter().any(|v| v.as_str() == Some("approval_id")));
        // additionalProperties: false
        assert_eq!(tool.input_schema["additionalProperties"], false);
        // meta has reserved: true
        assert_eq!(tool.meta.as_ref().unwrap()["reserved"], true);
    }

    #[tokio::test]
    async fn handle_meta_tool_check_pending() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("pending", None));
        let (result, is_error) = bridge
            .handle_meta_tool(
                "__apcore_approval_check",
                &json!({"approval_id": "abc-123"}),
            )
            .await;
        assert!(!is_error);
        assert_eq!(result["approval_id"].as_str(), Some("abc-123"));
        assert_eq!(result["status"].as_str(), Some("pending"));
        assert!(result.get("reason").is_none());
    }

    #[tokio::test]
    async fn handle_meta_tool_check_approved() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("approved", None));
        let (result, is_error) = bridge
            .handle_meta_tool(
                "__apcore_approval_check",
                &json!({"approval_id": "xyz-456"}),
            )
            .await;
        assert!(!is_error);
        assert_eq!(result["approval_id"].as_str(), Some("xyz-456"));
        assert_eq!(result["status"].as_str(), Some("approved"));
    }

    #[tokio::test]
    async fn handle_meta_tool_check_rejected_with_reason() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("rejected", Some("not allowed")));
        let (result, is_error) = bridge
            .handle_meta_tool(
                "__apcore_approval_check",
                &json!({"approval_id": "xyz-789"}),
            )
            .await;
        assert!(!is_error);
        assert_eq!(result["status"].as_str(), Some("rejected"));
        assert_eq!(result["reason"].as_str(), Some("not allowed"));
    }

    #[tokio::test]
    async fn handle_meta_tool_missing_approval_id_returns_is_error() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("pending", None));
        let (result, is_error) = bridge
            .handle_meta_tool("__apcore_approval_check", &json!({}))
            .await;
        assert!(is_error, "missing approval_id must set is_error");
        assert!(result.get("error").is_some());
    }

    #[tokio::test]
    async fn handle_meta_tool_empty_approval_id_returns_is_error() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("pending", None));
        let (result, is_error) = bridge
            .handle_meta_tool("__apcore_approval_check", &json!({"approval_id": ""}))
            .await;
        assert!(is_error, "empty approval_id must set is_error");
        assert!(result.get("error").is_some());
    }

    #[tokio::test]
    async fn handle_meta_tool_unknown_tool_returns_is_error() {
        let bridge = ApprovalBridge::new(StubApprovalHandler::new("pending", None));
        let (result, is_error) = bridge
            .handle_meta_tool("__apcore_something_else", &json!({"approval_id": "x"}))
            .await;
        assert!(is_error);
        assert!(result.get("error").is_some());
    }
}
