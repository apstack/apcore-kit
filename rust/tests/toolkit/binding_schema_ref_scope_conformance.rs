//! Drive binding schema-reference authorization through live registration.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use apcore::{ModuleError, Registry};
use apcore_kit::toolkit::{BindingLoader, TypedBindingHandler};

use crate::toolkit_fixture_support::load_json;

fn register(
    binding: &Path,
    reference: &str,
    schema_root: Option<&Path>,
    registry: &Registry,
) -> Result<Vec<String>, ModuleError> {
    let yaml = json!({
        "spec_version": "1.0",
        "bindings": [{
            "module_id": "probe",
            "target": "test:probe",
            "schema_ref": reference,
        }],
    });
    std::fs::write(binding, serde_yaml_ng::to_string(&yaml).unwrap()).unwrap();
    let handlers = HashMap::from([(
        "test:probe".to_string(),
        TypedBindingHandler {
            handler: Arc::new(|inputs, _| Box::pin(async move { Ok(inputs) })),
            input_schema: None,
            output_schema: None,
        },
    )]);
    let loader = BindingLoader::new();
    let loader = match schema_root {
        Some(root) => loader.with_schema_root(root),
        None => loader,
    };
    loader.register_into(binding, registry, &handlers, false, None)
}

#[test]
fn binding_schema_ref_scope() {
    let fixture = load_json("binding_schema_ref_scope.json");
    for case in fixture["test_cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = root.path().join("bindings/fixture.binding.yaml");
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        let mut reference = case["schema_ref"].as_str().unwrap().to_owned();
        let schema_root = case["schema_root"]
            .as_str()
            .map(|path| root.path().join(path));
        let input_schema = json!({"type": "object", "properties": {"payload": {"type": "string"}}});
        let output_schema = json!({"type": "object", "additionalProperties": false});
        if let Some(raw) = case["schema_file"].as_str() {
            let schema_path = root.path().join(raw);
            std::fs::create_dir_all(schema_path.parent().unwrap()).unwrap();
            let text = if case["invalid_document"].as_bool() == Some(true) {
                "[".to_string()
            } else {
                serde_yaml_ng::to_string(&json!({
                    "input_schema": input_schema,
                    "output_schema": output_schema,
                }))
                .unwrap()
            };
            std::fs::write(&schema_path, text).unwrap();
            if case["absolute"].as_bool() == Some(true) {
                reference = schema_path.to_string_lossy().into_owned();
            }
        }
        let registry = Registry::new();
        let result = register(&binding, &reference, schema_root.as_deref(), &registry);
        if case["expected"]["registered"].as_bool() == Some(true) {
            assert_eq!(
                result.unwrap_or_else(|err| panic!("{id}: {err}")),
                ["probe"]
            );
            let definition = registry.get_definition("probe").unwrap().unwrap();
            assert_eq!(definition.input_schema, input_schema, "{id}");
            assert_eq!(definition.output_schema, output_schema, "{id}");
        } else {
            let error = result.expect_err(id);
            assert_eq!(
                serde_json::to_value(error.code).unwrap(),
                case["expected"]["error_code"],
                "{id}"
            );
            assert!(!registry.has("probe"), "{id}");
        }
    }
}

#[cfg(unix)]
#[test]
fn reference_cannot_escape_through_a_symbolic_link() {
    let root = tempfile::tempdir().unwrap();
    let bindings = root.path().join("bindings");
    let outside = root.path().join("outside.yaml");
    std::fs::create_dir(&bindings).unwrap();
    std::fs::write(&outside, "input_schema: {}\noutput_schema: {}\n").unwrap();
    std::os::unix::fs::symlink(&outside, bindings.join("link.yaml")).unwrap();
    let registry = Registry::new();

    let error = register(
        &bindings.join("fixture.binding.yaml"),
        "link.yaml",
        None,
        &registry,
    )
    .expect_err("a linked target outside the authorized roots must be rejected");
    assert_eq!(
        error.code,
        apcore::ErrorCode::official("BINDING_FILE_INVALID")
    );
    assert!(!registry.has("probe"));
}
