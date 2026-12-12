use std::path::{Path, PathBuf};


fn write(dir: &Path, relative: &str, body: &str) -> PathBuf {
    let path = dir.join(relative);
    std::fs::write(&path, body).unwrap();
    path
}

// W4 — compound ACL operators must evaluate sub-conditions in the enclosing mode
// ---------------------------------------------------------------------------

mod w4 {
    use apcore::context::{Context, Identity};
    use apcore_kit::config::acl::{ACLRule, ACL};
    use apcore_kit::config::acl_handlers::{
        register_async_condition, register_condition, ACLConditionHandler,
    };
    use async_trait::async_trait;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    struct Fixed(bool);

    #[async_trait]
    impl ACLConditionHandler for Fixed {
        async fn evaluate(&self, _value: &Value, _ctx: &Context<Value>) -> bool {
            self.0
        }
    }

    fn ctx() -> Context<Value> {
        Context::new(Identity::new(
            "u".into(),
            "user".into(),
            vec![],
            HashMap::new(),
        ))
    }

    fn acl_with_or() -> ACL {
        ACL::init_builtin_handlers();
        let mut conditions = serde_json::Map::new();
        conditions.insert("$or".to_string(), json!([{ "_w4_mode_probe": true }]));
        ACL::new(
            vec![{
                let mut rule = ACLRule::new(vec!["*".to_string()], vec!["*".to_string()], "allow");
                rule.conditions = Some(Value::Object(conditions));
                rule
            }],
            "deny",
            None,
        )
    }

    /// PROTOCOL_SPEC §6.1: sub-conditions MUST be evaluated in the same mode as
    /// the enclosing call. `$or`/`$not` were registered only in the SYNC
    /// registry yet delegated to `evaluate_conditions_async`, which consults
    /// the ASYNC registry first — so a sync `ACL::check` resolved the
    /// sub-condition key from the async registry. Python and TypeScript resolve
    /// it from the sync registry only.
    #[tokio::test]
    async fn w4_or_sub_condition_resolves_from_the_enclosing_mode_registry() {
        // Sync registry says DENY, async registry says ALLOW for the same key.
        register_condition("_w4_mode_probe", std::sync::Arc::new(Fixed(false)));
        register_async_condition("_w4_mode_probe", std::sync::Arc::new(Fixed(true)));

        let acl = acl_with_or();
        let c = ctx();

        assert!(
            !acl.check(Some("caller"), "target", Some(&c)),
            "sync check must resolve the $or sub-condition from the SYNC registry (false -> deny)"
        );
        assert!(
            acl.async_check(Some("caller"), "target", Some(&c)).await,
            "async check must resolve it from the ASYNC registry (true -> allow)"
        );
    }
}

// ---------------------------------------------------------------------------
// W5 — a non-string `default_effect` must not be silently coerced
// ---------------------------------------------------------------------------

#[test]
fn w5_non_string_default_effect_is_rejected_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(
        dir.path(),
        "acl.yaml",
        "default_effect: true\nrules:\n  - callers: ['*']\n    targets: ['*']\n    effect: allow\n",
    );
    let err = apcore_kit::config::acl::ACL::load(p.to_str().unwrap())
        .expect_err("a non-string default_effect must be reported, not coerced to 'deny'");
    assert_eq!(err.wire_code(), "ACL_RULE_ERROR");
    assert!(
        err.message.contains("default_effect"),
        "error must name the offending key: {}",
        err.message
    );
}

#[test]
fn w5_absent_default_effect_still_defaults_to_deny() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(
        dir.path(),
        "acl.yaml",
        "rules:\n  - callers: ['a']\n    targets: ['b']\n    effect: allow\n",
    );
    let acl = apcore_kit::config::acl::ACL::load(p.to_str().unwrap()).expect("absent key is valid");
    assert!(!acl.check(Some("x"), "y", None), "default must be deny");
}

// ---------------------------------------------------------------------------
// W6 — an unknown condition key must leave a forensic record
// ---------------------------------------------------------------------------

mod w6 {
    use apcore::context::{Context, Identity};
    use apcore_kit::config::acl::{ACLRule, AuditEntry, ACL};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    fn acl_with_unknown_condition(captured: Arc<Mutex<Vec<AuditEntry>>>) -> ACL {
        ACL::init_builtin_handlers();
        let mut conditions = serde_json::Map::new();
        conditions.insert("_w6_never_registered".to_string(), json!(true));
        let mut acl = ACL::new(
            vec![{
                let mut rule = ACLRule::new(vec!["*".to_string()], vec!["*".to_string()], "allow");
                rule.conditions = Some(Value::Object(conditions));
                rule
            }],
            "deny",
            None,
        );
        acl.set_audit_logger(move |entry: &AuditEntry| {
            captured.lock().unwrap().push(entry.clone());
        });
        acl
    }

    fn ctx() -> Context<Value> {
        Context::new(Identity::new(
            "u".into(),
            "user".into(),
            vec![],
            HashMap::new(),
        ))
    }

    /// A typo'd condition key produces an identical DENY everywhere, so the
    /// audit record is the only way to tell it apart from "no rule matched".
    /// TypeScript sets `handlerError` on this branch; Rust left it null.
    #[test]
    fn w6_sync_unknown_condition_key_populates_handler_error() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let acl = acl_with_unknown_condition(Arc::clone(&captured));
        let _ = acl.check(Some("caller"), "target", Some(&ctx()));

        let entries = captured.lock().unwrap();
        let entry = entries.last().expect("an audit entry must be emitted");
        let err = entry
            .handler_error
            .as_deref()
            .expect("handler_error must be populated for an unknown condition key");
        assert!(
            err.contains("_w6_never_registered"),
            "handler_error must name the unknown key: {err}"
        );
    }

    #[tokio::test]
    async fn w6_async_unknown_condition_key_populates_handler_error() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let acl = acl_with_unknown_condition(Arc::clone(&captured));
        let _ = acl
            .async_check(Some("caller"), "target", Some(&ctx()))
            .await;

        let entries = captured.lock().unwrap();
        let entry = entries.last().expect("an audit entry must be emitted");
        assert!(
            entry
                .handler_error
                .as_deref()
                .is_some_and(|e| e.contains("_w6_never_registered")),
            "handler_error must name the unknown key, got {:?}",
            entry.handler_error
        );
    }
}

// ---------------------------------------------------------------------------
