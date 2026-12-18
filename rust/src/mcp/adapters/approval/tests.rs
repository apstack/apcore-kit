use super::*;
use crate::mcp::approval_store::ApprovalStatus;
use crate::mcp::helpers::ElicitResult;
use serde_json::json;
use std::sync::{Arc, Mutex};

fn binding_scope() -> apcore::ApprovalScope {
    apcore::ApprovalScope::try_new(
        "mcp",
        "test-partition",
        apcore::AuthorityScope::default(),
        "test-policy",
        0,
    )
    .unwrap()
}

fn scoped_request() -> ApprovalRequest {
    let mut request = ApprovalRequest::default();
    request.module_id = "sample.render".into();
    request.caller_id = Some("sample.caller".into());
    request.arguments = json!({"label": "draft", "options": {"width": 12, "height": 8}});
    request.context = Some(apcore::Context::new(apcore::Identity::new(
        "editor".into(),
        "user".into(),
        vec![],
        Default::default(),
    )));
    refresh_binding(&mut request);
    request
}

fn refresh_binding(request: &mut ApprovalRequest) {
    let identity = request
        .context
        .as_ref()
        .and_then(|context| context.identity.as_ref());
    request.binding = Some(ApprovalBinding {
        registry_namespace: "fixture-registry".into(),
        resolved_module_id: request.module_id.clone(),
        module_version: request
            .module_version
            .clone()
            .unwrap_or_else(|| "1.0.0".into()),
        version_slot: "major-1".into(),
        registration_generation: 1,
        caller_id: request.caller_id.clone(),
        identity_projection: identity
            .map(|who| json!([who.identity_type(), who.id(), who.authority_key()]).to_string()),
        canonical_args_digest: apcore::canonical_args_digest(&request.arguments).unwrap(),
        digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION.into(),
        scope: Some(binding_scope()),
    });
}

#[tokio::test]
async fn governed_approval_resumes_delegated_request_with_the_original_binding() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let mut request = scoped_request();
    let actor = request.context.as_ref().unwrap().identity.clone().unwrap();
    let owner = apcore::Identity::new("owner".into(), "user".into(), vec![], Default::default())
        .with_authority(Some(vec!["write".into()]), Some("issuer".into()))
        .unwrap();
    request.context = Some(apcore::Context::new(
        owner.delegate(actor, vec!["write".into()]).unwrap(),
    ));
    let binding = ApprovalBinding {
        registry_namespace: "registry".into(),
        resolved_module_id: request.module_id.clone(),
        module_version: "1.0.0".into(),
        version_slot: "stable".into(),
        registration_generation: 1,
        caller_id: request.caller_id.clone(),
        identity_projection: Some(
            json!(["user", "editor", request.authority_key().unwrap()]).to_string(),
        ),
        canonical_args_digest: "digest".into(),
        digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION.into(),
        scope: Some(binding_scope()),
    };
    request.binding = Some(binding.clone());
    request.module_version = Some(binding.module_version.clone());
    request.canonical_args_digest = Some(binding.canonical_args_digest.clone());

    let grant = handler.request_approval(&request).await.unwrap();
    let audit_id = grant.audit_id.as_deref().unwrap();
    let credential = grant.approval_id.as_deref().unwrap();
    assert!(store.resolve(audit_id, true, None).await.unwrap());
    assert!(
        handler
            .verify_approval(credential, &binding, 0)
            .await
            .unwrap()
            .valid
    );
    assert!(
        handler
            .verify_approval(credential, &binding, 0)
            .await
            .unwrap()
            .valid
    );
    let mut replacement = binding.clone();
    replacement.registration_generation += 1;
    assert!(
        !handler
            .verify_approval(credential, &replacement, 0)
            .await
            .unwrap()
            .valid
    );
    assert!(
        !handler
            .consume_approval(credential, &replacement, 0)
            .await
            .unwrap()
            .consumed
    );
    assert!(
        handler
            .consume_approval(credential, &binding, 0)
            .await
            .unwrap()
            .consumed
    );
    assert!(
        !handler
            .verify_approval(credential, &binding, 0)
            .await
            .unwrap()
            .valid
    );
}

#[tokio::test]
async fn storage_approval_notifies_with_a_public_record_id() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let notified = Arc::new(Mutex::new(None));
    let delivered = Arc::new(Mutex::new(Vec::new()));
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone())
        .with_notify({
            let notified = Arc::clone(&notified);
            move |id, _, _| *notified.lock().unwrap() = Some(id)
        })
        .with_credential_delivery({
            let delivered = Arc::clone(&delivered);
            move |id, credential| {
                delivered
                    .lock()
                    .unwrap()
                    .push((id.to_owned(), credential.to_owned()))
            }
        });
    let request = scoped_request();
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "pending");
    let audit_id = result
        .audit_id
        .as_deref()
        .expect("public approval record ID");
    let credential = result.approval_id.as_deref().expect("resume credential");
    assert!(Uuid::parse_str(audit_id).is_ok());
    assert_ne!(audit_id, credential);
    assert_eq!(notified.lock().unwrap().as_deref(), Some(audit_id));

    assert_eq!(
        *delivered.lock().unwrap(),
        [(audit_id.to_owned(), credential.to_owned())]
    );

    let identity = request.context.as_ref().unwrap().identity.as_ref();
    let status = scoped_approval_status(store.as_ref(), audit_id, identity).await;
    assert_eq!(status.status, "pending");
    assert!(status.approval_id.is_none());
    assert_eq!(status.audit_id.as_deref(), Some(audit_id));
    let anonymous = scoped_approval_status(store.as_ref(), audit_id, None).await;
    assert_eq!(anonymous.status, "rejected");
    assert!(anonymous.audit_id.is_none());
}

#[tokio::test]
async fn delegated_authority_binds_polling_and_one_time_consumption() {
    fn request(subject: &str, scopes: &[&str]) -> ApprovalRequest {
        let scope_set: Vec<_> = scopes.iter().map(|scope| (*scope).to_owned()).collect();
        let root = apcore::Identity::new(subject.into(), "user".into(), vec![], Default::default())
            .with_authority(
                Some(vec!["read".into(), "write".into()]),
                Some("issuer".into()),
            )
            .unwrap();
        let actor =
            apcore::Identity::new("editor".into(), "user".into(), vec![], Default::default());
        let mut request = scoped_request();
        request.context = Some(apcore::Context::new(
            root.delegate(actor, scope_set).unwrap(),
        ));
        refresh_binding(&mut request);
        request
    }
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let original = request("alice", &["read", "write"]);
    let result = handler.request_approval(&original).await.unwrap();
    let audit_id = result.audit_id.as_deref().unwrap();
    let credential = result.approval_id.as_deref().unwrap();
    assert!(store.resolve(audit_id, true, None).await.unwrap());

    for wrong in [
        scoped_request(),
        request("bob", &["read", "write"]),
        request("alice", &["read"]),
    ] {
        let identity = wrong.context.as_ref().unwrap().identity.as_ref();
        let status = scoped_approval_status(store.as_ref(), audit_id, identity).await;
        assert_eq!(status.status, "rejected");
        assert!(
            !handler
                .verify_approval(credential, wrong.binding.as_ref().unwrap(), 0)
                .await
                .unwrap()
                .valid
        );
    }
    let anonymous = scoped_approval_status(store.as_ref(), audit_id, None).await;
    assert_eq!(anonymous.status, "rejected");
    let identity = original.context.as_ref().unwrap().identity.as_ref();
    let status = scoped_approval_status(store.as_ref(), audit_id, identity).await;
    assert_eq!(status.status, "approved");
    let binding = original.binding.as_ref().unwrap();
    assert!(
        handler
            .consume_approval(credential, binding, 0)
            .await
            .unwrap()
            .consumed
    );
    assert!(
        !handler
            .consume_approval(credential, binding, 0)
            .await
            .unwrap()
            .consumed
    );
}

#[tokio::test]
async fn approved_invocation_consumes_its_credential_once() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let request = scoped_request();
    let binding = request.binding.as_ref().unwrap();
    let result = handler.request_approval(&request).await.unwrap();
    let audit_id = result.audit_id.as_deref().unwrap();
    let credential = result.approval_id.as_deref().unwrap();
    let pending = handler
        .verify_approval(credential, binding, 0)
        .await
        .unwrap();
    assert!(!pending.valid);
    assert!(store.resolve(audit_id, true, None).await.unwrap());

    let (first, second) = tokio::join!(
        handler.consume_approval(credential, binding, 0),
        handler.consume_approval(credential, binding, 0),
    );
    assert_ne!(first.unwrap().consumed, second.unwrap().consumed);
    assert_eq!(
        store.get_result(audit_id).await.unwrap().unwrap().status,
        ApprovalStatus::Approved
    );
}

#[tokio::test]
async fn revocation_after_verification_blocks_governed_consumption() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let mut request = scoped_request();
    request.audit_required = true;
    request.attempt_id = Some("draft-attempt".into());
    let binding = request.binding.as_ref().unwrap();
    let pending = handler.request_approval(&request).await.unwrap();
    let audit_id = pending.audit_id.as_deref().unwrap();
    let credential = pending.approval_id.as_deref().unwrap();
    assert!(store.resolve(audit_id, true, None).await.unwrap());
    assert!(
        !handler
            .consume_approval(credential, binding, 0)
            .await
            .unwrap()
            .consumed
    );
    assert!(
        !handler
            .confirm_approval_audit(audit_id, "other-attempt", "audit", None)
            .await
            .unwrap()
            .confirmed
    );
    assert!(
        handler
            .confirm_approval_audit(audit_id, "draft-attempt", "audit", None)
            .await
            .unwrap()
            .confirmed
    );
    assert_eq!(store.bump_revocation_epoch("other").await.unwrap(), 1);
    assert!(
        handler
            .verify_approval(credential, binding, 0)
            .await
            .unwrap()
            .valid
    );
    assert_eq!(
        store.bump_revocation_epoch("test-partition").await.unwrap(),
        1
    );
    assert!(
        !handler
            .consume_approval(credential, binding, 0)
            .await
            .unwrap()
            .consumed
    );
    assert!(
        !handler
            .verify_approval(credential, binding, 0)
            .await
            .unwrap()
            .valid
    );
}

#[tokio::test]
async fn phase_b_scope_covers_the_invocation_and_does_not_depend_on_object_key_order() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let request = scoped_request();
    let result = handler.request_approval(&request).await.unwrap();
    let audit_id = result.audit_id.as_deref().unwrap();
    let credential = result.approval_id.as_deref().unwrap();
    assert!(store.resolve(audit_id, true, None).await.unwrap());

    let binding = request.binding.as_ref().unwrap();
    for changed in [
        ApprovalBinding {
            registry_namespace: "replacement".into(),
            ..binding.clone()
        },
        ApprovalBinding {
            resolved_module_id: "sample.preview".into(),
            ..binding.clone()
        },
        ApprovalBinding {
            module_version: "2.0.0".into(),
            ..binding.clone()
        },
        ApprovalBinding {
            version_slot: "major-2".into(),
            ..binding.clone()
        },
        ApprovalBinding {
            registration_generation: 2,
            ..binding.clone()
        },
        ApprovalBinding {
            caller_id: None,
            ..binding.clone()
        },
        ApprovalBinding {
            identity_projection: None,
            ..binding.clone()
        },
        ApprovalBinding {
            canonical_args_digest: "changed".into(),
            ..binding.clone()
        },
        ApprovalBinding {
            digest_encoding_version: "replacement".into(),
            ..binding.clone()
        },
    ] {
        let decision = handler
            .verify_approval(credential, &changed, 0)
            .await
            .unwrap();
        assert!(!decision.valid);
    }

    let mut same = request;
    same.arguments = json!({"options": {"height": 8, "width": 12}, "label": "draft"});
    refresh_binding(&mut same);
    let binding = same.binding.as_ref().unwrap();
    let decision = handler
        .consume_approval(credential, binding, 0)
        .await
        .unwrap();
    assert!(decision.consumed);
    assert_eq!(decision.approval_correlation_id.as_deref(), Some(audit_id));
}

#[tokio::test]
async fn scoped_rejection_keeps_the_operator_note_in_the_store() {
    let store = Arc::new(crate::mcp::approval_store::InMemoryApprovalStore::new());
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let request = scoped_request();
    let pending = handler.request_approval(&request).await.unwrap();
    let id = pending.audit_id.unwrap();
    let note = "Sample internal review note";
    assert!(store.resolve(&id, false, Some(note.into())).await.unwrap());

    let status = scoped_approval_status(
        store.as_ref(),
        &id,
        request.context.as_ref().unwrap().identity.as_ref(),
    )
    .await;
    assert_eq!(status.status, "rejected");
    assert!(status.reason.is_none());
    assert!(status.approval_id.is_none());
    let decision = handler
        .verify_approval(
            pending.approval_id.as_deref().unwrap(),
            request.binding.as_ref().unwrap(),
            0,
        )
        .await
        .unwrap();
    assert!(!decision.valid);
    assert!(!decision
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains(note)));
    assert_eq!(
        store
            .get_result(&id)
            .await
            .unwrap()
            .unwrap()
            .reason
            .as_deref(),
        Some(note)
    );
}

#[tokio::test]
async fn status_only_store_remains_queryable_and_declines_scoped_approval() {
    use crate::mcp::approval_store::StoreResult;

    struct StatusOnly;

    #[async_trait]
    impl ApprovalStore for StatusOnly {
        async fn save_pending(&self, _: &str, _: &str, _: &serde_json::Value) -> StoreResult<()> {
            Ok(())
        }

        async fn get_result(&self, _: &str) -> StoreResult<Option<ApprovalRecord>> {
            Ok(Some(ApprovalRecord {
                status: ApprovalStatus::Approved,
                module_id: "sample.render".into(),
                reason: None,
            }))
        }

        async fn resolve(&self, _: &str, _: bool, _: Option<String>) -> StoreResult<bool> {
            Ok(true)
        }
    }

    let store = Arc::new(StatusOnly);
    let bridge = crate::mcp::APCoreMCP::builder()
        .backend(Arc::new(apcore::Registry::new()))
        .approval_store(store.clone())
        .build();
    assert!(
        matches!(bridge, Err(crate::mcp::apcore_mcp::APCoreMCPError::Config(message))
            if message.contains("requires a scoped approval store"))
    );
    let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
    let id = Uuid::new_v4().to_string();
    assert_eq!(
        store.get_result(&id).await.unwrap().unwrap().status,
        ApprovalStatus::Approved
    );
    let request = scoped_request();
    assert_eq!(
        handler.request_approval(&request).await.unwrap().status,
        "rejected"
    );
    assert_eq!(
        scoped_approval_status(store.as_ref(), &id, None)
            .await
            .status,
        "rejected"
    );
}

#[tokio::test(start_paused = true)]
async fn phase_b_expiry_enforces_both_deadlines_without_a_sweeper() {
    use std::time::Duration;

    for (resolved_ttl, pending_ttl) in [(60, 5), (5, 60)] {
        let store = Arc::new(
            crate::mcp::approval_store::InMemoryApprovalStore::with_options(
                Duration::from_secs(resolved_ttl),
                Duration::from_secs(pending_ttl),
                10,
            ),
        );
        let handler = GovernedStorageBackedApprovalHandler::new(store.clone());
        let request = scoped_request();
        let binding = request.binding.as_ref().unwrap();
        let result = handler.request_approval(&request).await.unwrap();
        let audit_id = result.audit_id.as_deref().unwrap();
        let credential = result.approval_id.as_deref().unwrap();
        assert!(store.resolve(audit_id, true, None).await.unwrap());
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(
            !handler
                .verify_approval(credential, binding, 0)
                .await
                .unwrap()
                .valid
        );
        assert!(
            !handler
                .consume_approval(credential, binding, 0)
                .await
                .unwrap()
                .consumed
        );
        assert!(store.get_result(audit_id).await.unwrap().is_none());
    }
}

fn mock_elicit(action: ElicitAction) -> ElicitCallback {
    Box::new(move |_msg, _schema| {
        let action = action.clone();
        Box::pin(async move {
            Some(ElicitResult {
                action,
                content: None,
            })
        })
    })
}

/// Create a mock elicit callback that returns `None`.
fn mock_elicit_none() -> ElicitCallback {
    Box::new(|_msg, _schema| Box::pin(async { None }))
}

/// Create a mock [`ApprovalRequest`] for testing.
///
/// Attaches a default `Context` so the request reaches the
/// elicitation path. [D10-005] requires the handler to reject
/// unconditionally when `request.context.is_none()`.
fn test_request() -> ApprovalRequest {
    use apcore::{Context, Identity};
    let mut req = ApprovalRequest::default();
    req.module_id = "test.dangerous_tool".to_string();
    req.arguments = json!({"path": "/etc/passwd"});
    req.description = Some("Delete a system file".to_string());
    req.tags = vec!["destructive".to_string()];
    req.context = Some(Context::new(Identity::new(
        "u1".into(),
        "user".into(),
        vec![],
        Default::default(),
    )));
    req
}

// -- request_approval tests -----------------------------------------------

#[tokio::test]
async fn test_request_approval_accepted() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Accept)));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "approved");
    assert!(result.reason.is_none());
}

#[tokio::test]
async fn native_elicitation_precedes_the_legacy_fallback() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Decline)));
    let mut request = test_request();
    request.context = request.context.as_ref().map(|ctx| {
        ctx.with_elicitation_handler(Some(Arc::new(|prompt| {
            Box::pin(async move {
                assert!(prompt.message.contains("test.dangerous_tool"));
                assert_eq!(
                    prompt.requested_schema.unwrap()["properties"]["approve"]["type"],
                    "boolean"
                );
                Ok(apcore::ElicitationResult::Accept {
                    content: serde_json::Map::from_iter([("approve".into(), json!(true))]),
                })
            })
        })))
    });
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "approved");
}

#[tokio::test]
async fn native_elicitation_error_does_not_fall_back_to_another_prompt() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Accept)));
    let mut request = test_request();
    request.context = request.context.as_ref().map(|ctx| {
        ctx.with_elicitation_handler(Some(Arc::new(|_| {
            Box::pin(async { Err(ModuleError::invalid_input("protected error detail")) })
        })))
    });
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(result.reason.as_deref(), Some("Elicitation request failed"));
}

#[tokio::test]
async fn test_request_approval_sends_nonempty_schema() {
    // The approval elicitation must carry a non-empty object schema; an
    // empty schema breaks form-rendering clients (Cursor / Codex).
    let captured: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
    let captured_clone = captured.clone();
    let cb: ElicitCallback = Box::new(move |_msg, schema| {
        let captured = captured_clone.clone();
        Box::pin(async move {
            *captured.lock().unwrap() = schema;
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: None,
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    handler.request_approval(&test_request()).await.unwrap();

    let schema = captured
        .lock()
        .unwrap()
        .clone()
        .expect("schema must be sent");
    assert_eq!(schema["type"], "object");
    assert!(schema["properties"]["approve"].is_object());
}

#[tokio::test]
async fn test_request_approval_accept_but_approve_false() {
    // action=accept with content.approve=false must reject.
    let cb: ElicitCallback = Box::new(move |_msg, _schema| {
        Box::pin(async move {
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: Some(json!({"approve": false})),
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
}

#[tokio::test]
async fn test_request_approval_accept_with_approve_true() {
    // action=accept with content.approve=true must approve.
    let cb: ElicitCallback = Box::new(move |_msg, _schema| {
        Box::pin(async move {
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: Some(json!({"approve": true})),
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "approved");
}

/// [A-D-AP-5] A present-but-unparseable `approve` must fail closed.
///
/// `as_bool().unwrap_or(true)` used to GRANT approval for `null`, `0` and
/// `""` — the wrong direction on a safety gate, and the opposite of
/// Python's `bool(...)` and TypeScript's `Boolean(...)`.
#[tokio::test]
async fn test_request_approval_accept_with_falsy_approve_is_rejected() {
    for falsy in [json!(null), json!(0), json!(""), json!([]), json!({})] {
        let value = falsy.clone();
        let cb: ElicitCallback = Box::new(move |_msg, _schema| {
            let value = value.clone();
            Box::pin(async move {
                Some(ElicitResult {
                    action: ElicitAction::Accept,
                    content: Some(json!({"approve": value})),
                })
            })
        });
        let handler = ElicitationApprovalHandler::new(Some(cb));
        let result = handler.request_approval(&test_request()).await.unwrap();
        assert_eq!(
            result.status, "rejected",
            "approve={falsy} must be rejected, not approved"
        );
    }
}

/// Truthy non-bools stay approved, matching Python's `bool(1)` /
/// `bool("yes")` and TypeScript's `Boolean(..)`.
#[tokio::test]
async fn test_request_approval_accept_with_truthy_approve_is_approved() {
    for truthy in [json!(1), json!("yes")] {
        let value = truthy.clone();
        let cb: ElicitCallback = Box::new(move |_msg, _schema| {
            let value = value.clone();
            Box::pin(async move {
                Some(ElicitResult {
                    action: ElicitAction::Accept,
                    content: Some(json!({"approve": value})),
                })
            })
        });
        let handler = ElicitationApprovalHandler::new(Some(cb));
        let result = handler.request_approval(&test_request()).await.unwrap();
        assert_eq!(
            result.status, "approved",
            "approve={truthy} must be approved"
        );
    }
}

/// An absent `approve` field still means approval — accept alone approves
/// in all three SDKs.
#[tokio::test]
async fn test_request_approval_accept_without_approve_field_is_approved() {
    let cb: ElicitCallback = Box::new(move |_msg, _schema| {
        Box::pin(async move {
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: Some(json!({"other": 1})),
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "approved");
}

#[tokio::test]
async fn test_request_approval_declined() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Decline)));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(result.reason.as_deref(), Some("User action: decline"));
}

#[tokio::test]
async fn test_request_approval_cancelled() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Cancel)));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(result.reason.as_deref(), Some("User action: cancel"));
}

#[tokio::test]
async fn test_request_approval_no_callback() {
    // [D10-005] `test_request()` attaches a context, so the
    // "No context available" branch is skipped and we hit the
    // missing-callback branch instead.
    let handler = ElicitationApprovalHandler::new(None);
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("No elicitation callback available")
    );
}

#[tokio::test]
async fn test_request_approval_has_context_no_callback() {
    // When context is present but no callback, falls through to the callback check.
    use apcore::Context;
    let handler = ElicitationApprovalHandler::new(None);
    let mut request = test_request();
    request.context = Some(Context::new(apcore::Identity::new(
        "u1".into(),
        "user".into(),
        vec![],
        Default::default(),
    )));
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("No elicitation callback available")
    );
}

#[tokio::test]
async fn test_request_approval_callback_none() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit_none()));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("Elicitation returned no response")
    );
}

// -- elicit callback panic-catching test (Ru-W2) ---------------------------

#[tokio::test]
async fn test_elicit_callback_panic_is_caught() {
    // [Ru-W2] The production code already uses `futures::FutureExt::catch_unwind`
    // (lines 118-131). A panicking callback must be caught and degraded to a
    // rejected ApprovalResult, NOT propagate as a panic.
    let panic_cb: ElicitCallback = Box::new(|_msg, _schema| {
        Box::pin(async move {
            panic!("elicit callback panicked intentionally");
        })
    });
    use apcore::{Context, Identity};
    let handler = ElicitationApprovalHandler::new(Some(panic_cb));
    let req = {
        let mut r = ApprovalRequest::default();
        r.module_id = "test_module".to_string();
        r.arguments = serde_json::json!({});
        // [D10-005] Context required so we reach the elicit path.
        r.context = Some(Context::new(Identity::new(
            "u1".into(),
            "user".into(),
            vec![],
            Default::default(),
        )));
        r
    };
    let result = handler.request_approval(&req).await;
    assert!(
        result.is_ok(),
        "panicking callback must not propagate as Err"
    );
    let approval = result.unwrap();
    assert_eq!(
        approval.status, "rejected",
        "panicking callback must yield rejected status"
    );
    assert_eq!(
        approval.reason.as_deref(),
        Some("Elicitation request failed"),
        "panic rejection reason must be 'Elicitation request failed'"
    );
}

// -- check_approval tests -------------------------------------------------

#[tokio::test]
async fn test_verify_and_consume_approval_always_rejected() {
    let handler = ElicitationApprovalHandler::new(None);
    let binding = apcore::ApprovalBinding {
        registry_namespace: "ns".to_string(),
        resolved_module_id: "demo.mod".to_string(),
        module_version: "1.0.0".to_string(),
        version_slot: "default".to_string(),
        registration_generation: 1,
        caller_id: None,
        identity_projection: None,
        canonical_args_digest: "d".to_string(),
        digest_encoding_version: apcore::ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION
            .to_string(),
        scope: None,
    };
    let verified = handler
        .verify_approval("any-id-123", &binding, 0)
        .await
        .unwrap();
    assert!(!verified.valid);
    assert_eq!(verified.status, "mismatch");
    let consumed = handler
        .consume_approval("any-id-123", &binding, 0)
        .await
        .unwrap();
    assert!(!consumed.consumed);
    assert_eq!(consumed.status, "mismatch");
}

// -- message format test --------------------------------------------------

#[tokio::test]
async fn test_approval_message_format() {
    let captured_msg = Arc::new(Mutex::new(String::new()));
    let captured_clone = captured_msg.clone();
    let cb: ElicitCallback = Box::new(move |msg, _schema| {
        let captured = captured_clone.clone();
        Box::pin(async move {
            *captured.lock().unwrap() = msg;
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: None,
            })
        })
    });

    let handler = ElicitationApprovalHandler::new(Some(cb));
    let request = test_request();
    handler.request_approval(&request).await.unwrap();

    let msg = captured_msg.lock().unwrap().clone();
    assert!(
        msg.contains("test.dangerous_tool"),
        "message should contain module_id"
    );
    assert!(
        msg.contains("Delete a system file"),
        "message should contain description"
    );
    assert!(
        msg.contains("/etc/passwd"),
        "message should contain arguments"
    );
}

// -- Issue D10-001/D10-002: context-not-present rejection branch ----------

#[tokio::test]
async fn test_request_approval_no_context_no_callback_returns_rejected() {
    // D10-002: When no context AND no callback, result must be Ok(rejected),
    // not Err. Reason must indicate "No context available for elicitation".
    let handler = ElicitationApprovalHandler::new(None);
    let request = {
        let mut r = ApprovalRequest::default();
        r.module_id = "test.tool".to_string();
        r.arguments = json!({});
        r
    };
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("No context available for elicitation"),
        "should return 'No context available for elicitation' when context is None and no callback"
    );
}

// -- Issue D10-005: unconditional rejection on missing context ------------

#[tokio::test]
async fn test_request_approval_no_context_with_callback_returns_rejected() {
    // [D10-005] Python and TypeScript unconditionally reject when
    // `request.context` is None — the elicit callback is NEVER
    // invoked because the security-gated approval handler should not
    // act without an identity/context attached to the request. Rust
    // previously special-cased the branch and only rejected when
    // both context and elicit were absent, so it would call the
    // callback for `context == None` if a constructor-injected
    // `elicit` was present. This is a cross-language behavioral
    // divergence on a security-sensitive surface.
    use std::sync::atomic::{AtomicBool, Ordering};
    let callback_called = Arc::new(AtomicBool::new(false));
    let flag = callback_called.clone();
    let cb: ElicitCallback = Box::new(move |_msg, _schema| {
        let flag = flag.clone();
        Box::pin(async move {
            flag.store(true, Ordering::SeqCst);
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: None,
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let request = {
        let mut r = ApprovalRequest::default();
        r.module_id = "test.tool".to_string();
        r.arguments = json!({});
        // context intentionally None
        r
    };
    let result = handler.request_approval(&request).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("No context available for elicitation"),
        "missing context must reject regardless of callback availability"
    );
    assert!(
        !callback_called.load(Ordering::SeqCst),
        "elicit callback must NOT be invoked when context is None"
    );
}

// -- Issue D11-020: Unknown action variant maps to rejected ---------------

#[tokio::test]
async fn test_unknown_action_maps_to_rejected_with_reason() {
    // D11-020: Unknown action strings must map to rejected with the
    // raw action string in the reason.
    let action_str = "unknown-action";
    let action = ElicitAction::Unknown(action_str.to_string());
    let cb: ElicitCallback = Box::new(move |_msg, _schema| {
        let a = action.clone();
        Box::pin(async move {
            Some(ElicitResult {
                action: a,
                content: None,
            })
        })
    });
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let result = handler.request_approval(&test_request()).await.unwrap();
    assert_eq!(result.status, "rejected");
    assert_eq!(
        result.reason.as_deref(),
        Some("User action: unknown-action"),
        "unknown action must be rejected with 'User action: <raw_string>'"
    );
}

#[test]
fn test_unknown_action_deserializes_from_unknown_string() {
    // D11-020: Unknown action strings must not cause deserialization error.
    let raw = r#"{"action": "unknown-action"}"#;
    let result: ElicitResult = serde_json::from_str(raw).unwrap();
    assert_eq!(
        result.action,
        ElicitAction::Unknown("unknown-action".to_string())
    );
}

// -- Issue D11-019 partial: arguments formatted as JSON (not debug repr) -

#[tokio::test]
async fn test_approval_message_arguments_formatted_as_json() {
    // D11-019: Arguments must be formatted as JSON (e.g. {"key":"val"}),
    // not as Rust debug repr. serde_json's Display uses JSON format — correct.
    let captured_msg = Arc::new(Mutex::new(String::new()));
    let captured_clone = captured_msg.clone();
    let cb: ElicitCallback = Box::new(move |msg, _schema| {
        let captured = captured_clone.clone();
        Box::pin(async move {
            *captured.lock().unwrap() = msg;
            Some(ElicitResult {
                action: ElicitAction::Accept,
                content: None,
            })
        })
    });

    use apcore::{Context, Identity};
    let handler = ElicitationApprovalHandler::new(Some(cb));
    let request = {
        let mut r = ApprovalRequest::default();
        r.module_id = "test.tool".to_string();
        r.arguments = json!({"key": "val"});
        // [D10-005] Context required so we reach the elicit path.
        r.context = Some(Context::new(Identity::new(
            "u1".into(),
            "user".into(),
            vec![],
            Default::default(),
        )));
        r
    };
    handler.request_approval(&request).await.unwrap();

    let msg = captured_msg.lock().unwrap().clone();
    // JSON format: {"key":"val"} — must contain the key in JSON, not Rust debug
    assert!(
        msg.contains("\"key\""),
        "arguments must be JSON-formatted in message: {msg}"
    );
    assert!(
        msg.contains("\"val\""),
        "arguments must be JSON-formatted in message: {msg}"
    );
}

// -- Debug impl test ------------------------------------------------------

#[test]
fn test_debug_with_callback() {
    let handler = ElicitationApprovalHandler::new(Some(mock_elicit(ElicitAction::Accept)));
    let debug_str = format!("{:?}", handler);
    assert!(debug_str.contains("has_elicit: true"));
}

#[test]
fn test_debug_without_callback() {
    let handler = ElicitationApprovalHandler::new(None);
    let debug_str = format!("{:?}", handler);
    assert!(debug_str.contains("has_elicit: false"));
}
