use std::cell::RefCell;
use std::future::Future;

use apcore::{AuditRecoveryPayload, AuditStatus, StreamCompletion};
use serde_json::{Map, Value};

pub(crate) struct AuditResponse {
    payload: AuditRecoveryPayload,
    error_code: Option<String>,
}

impl AuditResponse {
    pub(crate) fn write(self, metadata: &mut Map<String, Value>) {
        let mut fields = self.payload.to_details();
        let key = if let Some(code) = self.error_code {
            fields.insert("error_code".into(), Value::String(code));
            "recovery"
        } else {
            "audit_diagnostic"
        };
        metadata.insert(key.into(), Value::Object(fields));
    }
}

tokio::task_local! {
    static AUDIT_RESPONSE: RefCell<Option<AuditResponse>>;
}

pub(crate) async fn capture<T>(operation: impl Future<Output = T>) -> (T, Option<AuditResponse>) {
    AUDIT_RESPONSE
        .scope(RefCell::new(None), async {
            let result = operation.await;
            (
                result,
                AUDIT_RESPONSE.with(|audit| audit.borrow_mut().take()),
            )
        })
        .await
}

pub(crate) fn publish(payload: AuditRecoveryPayload, error_code: Option<String>) {
    let _ = AUDIT_RESPONSE.try_with(|audit| {
        *audit.borrow_mut() = Some(AuditResponse {
            payload,
            error_code,
        });
    });
}

pub(crate) fn observe_completion(completion: &StreamCompletion, error_code: Option<&str>) {
    let (
        Some(audit_id),
        Some(attempt_id),
        Some(trace_id),
        Some(execution_state),
        Some(audit_status),
        Some(module_outcome),
    ) = (
        &completion.audit_id,
        &completion.attempt_id,
        &completion.trace_id,
        completion.execution_state,
        completion.audit_status,
        completion.module_outcome,
    )
    else {
        return;
    };
    if audit_status != AuditStatus::Recorded {
        publish(
            AuditRecoveryPayload {
                audit_id: audit_id.clone(),
                attempt_id: attempt_id.clone(),
                trace_id: trace_id.clone(),
                idempotency_key: completion.idempotency_key.clone(),
                execution_state,
                executed: completion.executed,
                audit_status,
                module_outcome,
                module_error_code: completion.module_error_code.clone(),
                retryable: completion.retryable.unwrap_or(false),
            },
            error_code.map(str::to_owned),
        );
    }
}
