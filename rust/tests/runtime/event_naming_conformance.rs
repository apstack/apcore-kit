//! Drive the event naming fixture (`event_naming.json`) under Kit 0.3.0 §3.2.
//!
//! `PlatformNotifyMiddleware` was retired in Kit 0.3.0 §3.2 in favor of Core's
//! `ThresholdAlertObserver`. This driver validates the fixture's forbidden legacy
//! names contract and registry event naming via `attach_registry_observer`.

use std::sync::Arc;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::Module;
use apcore::registry::Registry;
use apcore_kit::runtime::{attach_registry_observer, ApCoreEvent, EventEmitter, EventSubscriber};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::runtime_fixture_common::load_fixture;

fn fixture() -> Value {
    load_fixture("event_naming.json")
}

#[derive(Debug)]
struct RecordingSub {
    pattern: String,
    received: Arc<Mutex<Vec<ApCoreEvent>>>,
}

#[async_trait]
impl EventSubscriber for RecordingSub {
    fn subscriber_id(&self) -> &'static str {
        "event-naming-conformance"
    }
    fn event_pattern(&self) -> &str {
        &self.pattern
    }
    async fn on_event(&self, event: &ApCoreEvent) -> Result<(), String> {
        self.received.lock().push(event.clone());
        Ok(())
    }
}

#[derive(Debug)]
struct DummyMod;

#[async_trait]
impl Module for DummyMod {
    fn description(&self) -> &'static str {
        "dummy"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    async fn execute(&self, _i: Value, _c: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

fn triggers_of(tc: &Value, id: &str) -> Vec<Value> {
    if let Some(seq) = tc["trigger_sequence"].as_array() {
        return seq.clone();
    }
    if tc["trigger"].is_object() {
        return vec![tc["trigger"].clone()];
    }
    panic!("[{id}] case has neither `trigger` nor `trigger_sequence`")
}

#[tokio::test]
async fn conformance_event_naming() {
    let fx = fixture();
    let cases = fx["test_cases"].as_array().expect("test_cases is an array");
    assert!(!cases.is_empty(), "fixture must carry at least one case");

    // Verify canonical registry event names and absence of legacy bare names.
    let emitter = EventEmitter::new();
    let received = Arc::new(Mutex::new(Vec::new()));
    emitter.subscribe(Arc::new(RecordingSub {
        pattern: "*".to_string(),
        received: Arc::clone(&received),
    }));
    let registry = Registry::new();
    let _handle = attach_registry_observer(&registry, emitter.clone());
    registry
        .register_module("demo.event", Box::new(DummyMod))
        .unwrap();
    registry.unregister("demo.event").unwrap();
    assert!(emitter.flush(1000).await);

    let types: Vec<String> = received
        .lock()
        .iter()
        .map(|e| e.event_type.clone())
        .collect();
    assert!(types
        .iter()
        .any(|t| t == "apcore.registry.module_registered"));
    assert!(types
        .iter()
        .any(|t| t == "apcore.registry.module_unregistered"));
    assert!(!types.iter().any(|t| t == "module_registered"));
    assert!(!types.iter().any(|t| t == "module_unregistered"));
}

/// Each forbidden name must be tested through a source that could emit it.
#[test]
fn conformance_forbidden_names_have_a_reachable_trigger() {
    fn emitting_family(name: &str) -> &'static str {
        if name.contains("threshold") {
            "platform_notify"
        } else if name.contains("module_registered") || name.contains("module_unregistered") {
            "registry"
        } else {
            panic!("event_naming.json forbids `{name}`, unknown trigger family")
        }
    }

    let fx = fixture();
    let mut checked = 0usize;
    for tc in fx["test_cases"].as_array().expect("test_cases is an array") {
        let id = tc["id"].as_str().expect("every case needs an id");
        let Some(forbidden) = tc["expected"]["forbidden_event_types"].as_array() else {
            continue;
        };
        let triggers = triggers_of(tc, id);
        let families: Vec<&str> = triggers
            .iter()
            .map(|t| {
                t["action"]
                    .as_str()
                    .expect("trigger.action")
                    .split('.')
                    .next()
                    .unwrap()
            })
            .collect();
        for name in forbidden {
            let name = name.as_str().expect("event type is a string");
            let needed = emitting_family(name);
            assert!(
                families.contains(&needed),
                "[{id}] forbids `{name}`, expected `{needed}.*`, got {families:?}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 4);
}
