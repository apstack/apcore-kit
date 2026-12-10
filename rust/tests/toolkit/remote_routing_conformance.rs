//! Fixture driver for `remote_routing.json`.

use std::cell::Cell;

use apcore_kit::toolkit::remote_routing::{
    route_remote, DispatchState, RemoteCallError, RemoteRouteError,
};
use serde_json::Value;

fn fixture() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("conformance/toolkit/fixtures/remote_routing.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("parse")
}

#[test]
fn remote_routing_fixture() {
    let fx = fixture();
    for case in fx["cases"].as_array().expect("cases") {
        let spec = &case["input"];
        let expected = &case["expected"];
        let remote = Cell::new(0usize);
        let local = Cell::new(0usize);
        let fallback = Cell::new(0usize);

        let remote_error = spec.get("remote_error");
        let result = route_remote(
            spec["execution_target"].as_str().expect("execution_target"),
            || {
                local.set(local.get() + 1);
                "local-output"
            },
            || {
                remote.set(remote.get() + 1);
                if let Some(error) = remote_error {
                    let mut err =
                        RemoteCallError::new(error["kind"].as_str().expect("remote_error.kind"));
                    err.dispatch_state = match error
                        .get("dispatch_state")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                    {
                        "not_dispatched" => DispatchState::NotDispatched,
                        "possibly_dispatched" => DispatchState::PossiblyDispatched,
                        _ => DispatchState::Unknown,
                    };
                    err.status = error
                        .get("status")
                        .and_then(Value::as_u64)
                        .map(|v| v as u16);
                    return Err(err);
                }
                Ok("remote-output")
            },
            || {
                fallback.set(fallback.get() + 1);
                "fallback-output"
            },
            spec.get("endpoint_configured")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            spec.get("offline")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            spec.get("repeatability")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
            &spec
                .get("fallback_on_status_codes")
                .and_then(Value::as_array)
                .map(|codes| {
                    codes
                        .iter()
                        .filter_map(Value::as_u64)
                        .map(|v| v as u16)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );

        if expected
            .get("propagate_remote_error")
            .and_then(Value::as_bool)
            == Some(true)
        {
            let Err(RemoteRouteError {
                cause: _,
                provenance,
            }) = result
            else {
                panic!("[{}] expected propagated error", case["id"]);
            };
            assert_eq!(
                serde_json::to_value(provenance).unwrap(),
                expected["provenance"],
                "[{}]",
                case["id"]
            );
        } else {
            let result = result.expect("route succeeds");
            assert_eq!(result.output, expected["output"].as_str().unwrap());
            assert_eq!(
                serde_json::to_value(&result.provenance).unwrap(),
                expected["provenance"],
                "[{}]",
                case["id"]
            );
        }

        assert_eq!(
            serde_json::json!({
                "remote": remote.get(),
                "local": local.get(),
                "fallback": fallback.get(),
            }),
            expected["calls"],
            "[{}]",
            case["id"]
        );
    }
}
