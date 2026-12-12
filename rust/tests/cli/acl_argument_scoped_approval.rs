// apcore-cli — End-to-end verification that an ACL-sourced approval requirement
// reaches `CliApprovalHandler` (apcore >= 0.28.0, PROTOCOL_SPEC §6.1.6-§6.1.8,
// §6.9 rows 3-5, apcore#108).
//
// Before spec v1.28.0 the Step-5 approval gate fired only when the module's own
// `annotations.requires_approval` was true, so the CLI's handler only ever saw
// annotation-gated modules. The gate now fires on the **union** of the
// annotation, an ACL rule carrying `approval: required`, and `gate_destructive`
// — which means a module annotated `requires_approval: false` can now be routed
// through `CliApprovalHandler`.
//
// That matters here because the handler's adapter rebuilds a `module_def` from
// `request.annotations.requires_approval` and returns early when it is not
// `true`. The gate rewrites the annotation to the *effective* value before
// building the request, so the early return must not fire for an ACL-sourced
// requirement — this test measures that rather than inferring it from the code
// path. (apcore-cli-python shipped a handler that failed the equivalent check.)

use apcore_kit::config::{ACLAuthorizer, ACLRule, ApprovalRequirement, ACL};
use apcore::module::Module;
use apcore::{Executor, ModuleAnnotations, Registry};
use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalVerification, GovernedApprovalHandler,
};
use apcore::InMemoryGovernedApprovalHandler;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// A stand-in for `git push`: annotated `requires_approval: false`, so only an
/// ACL rule can put one of its calls to a human.
struct GitPush;

#[async_trait::async_trait]
impl Module for GitPush {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "remote": {"type": "string"},
                "force": {"type": "boolean"}
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn description(&self) -> &str {
        "Push to a remote"
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: false,
            ..Default::default()
        }
    }

    async fn execute(
        &self,
        inputs: Value,
        _ctx: &apcore::Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        let force = inputs
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(json!({"pushed": true, "force": force}))
    }
}

/// Executor holding `git.push`, an argument-scoped approval rule ahead of a
/// broad allow, and a governed approval handler.
///
/// `auto_approve` selects the in-memory handler's disposition. The rejecting
/// variant is what makes these tests discriminating — a passing call proves
/// nothing on its own, since a gate that never fired would also let the call
/// through. The CLI binds `GovernedCliApprovalHandler` in production; these
/// tests isolate the ACL-to-handler wiring from the interactive prompt.
fn executor_with_argument_scoped_rule(auto_approve: bool) -> Executor {
    let handler: Arc<dyn GovernedApprovalHandler> = if auto_approve {
        Arc::new(InMemoryGovernedApprovalHandler::new("approved"))
    } else {
        Arc::new(InMemoryGovernedApprovalHandler::new("rejected"))
    };
    executor_with_argument_scoped_rule_and_handler(handler)
}

fn executor_with_argument_scoped_rule_and_handler(
    handler: Arc<dyn GovernedApprovalHandler>,
) -> Executor {
    let registry = Registry::new();
    registry
        .register_module("git.push", Box::new(GitPush))
        .expect("git.push registers");

    // ACLRule deliberately implements no `Default` (apcore#108) and is
    // `#[non_exhaustive]` as of apcore 0.29.0 (api-surface-conventions.md
    // §9.1), so a downstream crate builds one through `ACLRule::new` and
    // assigns the optional fields on the returned value — the only form that
    // compiles across the package boundary.
    let mut narrow = ACLRule::new(vec!["*".to_string()], vec!["git.push".to_string()], "allow");
    narrow.approval = Some(ApprovalRequirement::Required);
    narrow.conditions = Some(json!({"arguments": {"has_key": ["force"]}}));

    let broad = ACLRule::new(vec!["*".to_string()], vec!["*".to_string()], "allow");

    let acl = ACL::try_new(vec![narrow, broad], "deny", None).expect("ACL is well-formed");
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(acl)));
    governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
    governance.approval_handler = Some(handler);
    Executor::new_default(Arc::new(registry)).with_governed(governance)
}

#[tokio::test]
async fn ungated_call_runs_without_reaching_the_handler() {
    let executor = executor_with_argument_scoped_rule(/*auto_approve*/ true);

    let result = executor
        .call("git.push", json!({"remote": "origin"}), None, None)
        .await
        .expect("a plain push carries no `force` key, so the rule does not match");

    assert_eq!(result, json!({"pushed": true, "force": false}));
}

#[tokio::test]
async fn acl_sourced_approval_reaches_the_cli_handler_and_the_call_runs() {
    let executor = executor_with_argument_scoped_rule(/*auto_approve*/ true);

    // `force` is present, so the narrow rule matches and carries
    // `approval: required` even though the module annotation says false.
    // The gate must invoke CliApprovalHandler rather than skipping, and the
    // handler's auto-approve answer must be accepted as an ApprovalResult.
    let result = executor
        .call(
            "git.push",
            json!({"remote": "origin", "force": true}),
            None,
            None,
        )
        .await
        .expect("the ACL requires a human; the CLI handler answers in auto-approve mode");

    assert_eq!(result, json!({"pushed": true, "force": true}));
}

#[tokio::test]
async fn preflight_reports_the_governance_effective_requirement() {
    // §7.9.5: `validate()` reports the union, which `apcli validate` and the
    // `--dry-run` path forward verbatim as `requires_approval`.
    let executor = executor_with_argument_scoped_rule(/*auto_approve*/ true);

    let plain = executor
        .validate("git.push", &json!({"remote": "origin"}), None)
        .await
        .expect("preflight succeeds");
    let forced = executor
        .validate(
            "git.push",
            &json!({"remote": "origin", "force": true}),
            None,
        )
        .await
        .expect("preflight succeeds");

    assert!(
        !plain.requires_approval,
        "a push with no `force` needs no human"
    );
    assert!(
        forced.requires_approval,
        "the ACL requires a human for a push carrying `force`, even though the \
         module annotation says requires_approval: false"
    );
}

/// Records every request handed to it and always refuses.
///
/// The discriminating test deliberately does **not** use `CliApprovalHandler`
/// with auto-approve off. That handler's refusal depends on stdin not being a
/// terminal, and `cargo test` does not redirect stdin — so run from an
/// interactive shell it prints its prompt, blocks for the full timeout and then
/// answers `ApprovalTimeout` instead of `ApprovalDenied`. A stub removes the
/// ambient dependency entirely and lets the test assert the stronger property
/// directly: that the gate *consulted a handler at all*, and for which call.
#[derive(Debug)]
struct RecordingRefusingHandler {
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl GovernedApprovalHandler for RecordingRefusingHandler {
    async fn request_approval(
        &self,
        request: &apcore::ApprovalRequest,
    ) -> Result<apcore::ApprovalResult, apcore::errors::ModuleError> {
        let mut keys: Vec<String> = request
            .arguments
            .as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        self.seen
            .lock()
            .expect("lock")
            .push(format!("{}({})", request.module_id, keys.join(",")));

        let mut result = apcore::ApprovalResult::default();
        result.status = "rejected".to_string();
        result.reason = Some("refused by the test handler".to_string());
        Ok(result)
    }

    async fn verify_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalVerification, apcore::errors::ModuleError> {
        Ok(ApprovalVerification {
            valid: false,
            status: "rejected".to_string(),
            reason: None,
            approval_correlation_id: None,
        })
    }

    async fn consume_approval(
        &self,
        _credential: &str,
        _binding: &ApprovalBinding,
        _now_ms: i64,
    ) -> Result<ApprovalConsumeResult, apcore::errors::ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: false,
            status: "rejected".to_string(),
            reason: None,
            approval_correlation_id: None,
        })
    }
}

#[tokio::test]
async fn a_refusing_handler_is_consulted_only_for_the_acl_matched_call() {
    // The discriminating case. If the gate did not fire — or fired but never
    // reached the registered handler — both calls would succeed and `seen`
    // would stay empty, which no other assertion in this file would catch.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let executor = executor_with_argument_scoped_rule_and_handler(Arc::new(
        RecordingRefusingHandler {
            seen: Arc::clone(&seen),
        },
    ));

    let plain = executor
        .call("git.push", json!({"remote": "origin"}), None, None)
        .await;
    assert!(
        plain.is_ok(),
        "a push with no `force` does not match the approval rule, so the \
         refusing handler must never be consulted for it: {plain:?}"
    );
    assert!(
        seen.lock().expect("lock").is_empty(),
        "the handler must not have been consulted for the ungated call, but saw: {:?}",
        seen.lock().expect("lock")
    );

    let forced = executor
        .call(
            "git.push",
            json!({"remote": "origin", "force": true}),
            None,
            None,
        )
        .await;
    let err = forced.expect_err(
        "the ACL requires a human for a push carrying `force`, and the handler refused",
    );
    assert_eq!(
        err.code,
        apcore::errors::ErrorCode::ApprovalDenied,
        "the refusal must surface as APPROVAL_DENIED (exit 46), not as a \
         generic execute error: {err:?}"
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        vec!["git.push(force,remote)".to_string()],
        "the gate must have consulted the handler exactly once, for the \
         `force`-carrying call"
    );
}
