//! Filesystem discovery regressions that follow the host implementation into Kit.

use std::path::PathBuf;
use std::sync::Arc;

use apcore::errors::{ErrorCode, ModuleError};
use apcore::Registry;
use apcore_kit::toolkit::{scan_extensions, DefaultDiscoverer, DiscoveredFile, ModuleFactory};

use crate::toolkit_fixture_support::{fixture_path, probe_module};

fn code_str(err: &ModuleError) -> String {
    serde_json::to_value(err.code)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

// ===========================================================================
// Contract: Scanner.scan_extensions
// ===========================================================================

// clause: registry_system.scan_extensions.input.root.missing
#[test]
fn scan_extensions_input_root_missing_rejected() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let missing = tmp.path().join("does_not_exist");
    let err = scan_extensions(&missing, 8, false, None, &[]).expect_err("missing root must error");
    assert_eq!(err.code, ErrorCode::official("CONFIG_NOT_FOUND"));
    assert_eq!(code_str(&err), "CONFIG_NOT_FOUND");
}

// clause: registry_system.scan_extensions.error.CONFIG_NOT_FOUND
#[test]
fn scan_extensions_error_config_not_found() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let err = scan_extensions(&tmp.path().join("nope"), 8, false, None, &[])
        .expect_err("missing root must error");
    assert_eq!(err.code, ErrorCode::official("CONFIG_NOT_FOUND"));
    assert_eq!(code_str(&err), "CONFIG_NOT_FOUND");
}

// clause: registry_system.scan_extensions.return.discovered_modules
#[test]
fn scan_extensions_return_ordered_records() {
    // On success returns a sequence of DiscoveredFile records (path + derived
    // canonical id). Rust returns DiscoveredFile (path-only payload; module-ID
    // derivation downstream) — D10-014.
    let tmp = tempfile::tempdir().expect("tempdir");
    let ext = tmp.path().join("ext");
    std::fs::create_dir(&ext).expect("mkdir ext");
    std::fs::write(ext.join("hello.rs"), b"struct HelloModule;").expect("write hello");
    std::fs::write(ext.join("greet.rs"), b"struct GreetModule;").expect("write greet");

    let results: Vec<DiscoveredFile> =
        scan_extensions(&ext, 8, false, None, &[]).expect("scan succeeds");
    let ids: std::collections::HashSet<String> =
        results.iter().map(|dm| dm.canonical_id.clone()).collect();
    assert_eq!(
        ids,
        ["hello".to_string(), "greet".to_string()]
            .into_iter()
            .collect()
    );
    // Records expose a concrete file path with the .rs suffix.
    assert!(results
        .iter()
        .all(|dm| dm.file_path.extension().and_then(|e| e.to_str()) == Some("rs")));
}

// clause: registry_system.scan_extensions.property.async
#[test]
fn scan_extensions_property_async_false() {
    // Contract declares async: false -> scan_extensions is a plain sync call.
    let tmp = tempfile::tempdir().expect("tempdir");
    let results = scan_extensions(tmp.path(), 8, false, None, &[]).expect("scan empty");
    assert!(results.is_empty());
}

// clause: registry_system.scan_extensions.property.pure
#[test]
fn scan_extensions_property_pure_false_reads_filesystem() {
    // Contract declares pure: false (reads the filesystem). Adding a file
    // changes the output for the same root argument.
    let tmp = tempfile::tempdir().expect("tempdir");
    let ext = tmp.path().join("ext");
    std::fs::create_dir(&ext).expect("mkdir ext");
    std::fs::write(ext.join("a.rs"), b"struct A;").expect("write a");
    let first: std::collections::HashSet<String> = scan_extensions(&ext, 8, false, None, &[])
        .expect("scan 1")
        .iter()
        .map(|dm| dm.canonical_id.clone())
        .collect();
    std::fs::write(ext.join("b.rs"), b"struct B;").expect("write b");
    let second: std::collections::HashSet<String> = scan_extensions(&ext, 8, false, None, &[])
        .expect("scan 2")
        .iter()
        .map(|dm| dm.canonical_id.clone())
        .collect();
    assert_eq!(first, ["a".to_string()].into_iter().collect());
    assert_eq!(
        second,
        ["a".to_string(), "b".to_string()].into_iter().collect()
    );
}

// clause: registry_system.scan_extensions.property.thread_safe
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scan_extensions_property_thread_safe() {
    // Contract declares thread_safe: true (no shared mutable state). >=8
    // concurrent scans of the same root return consistent results.
    let tmp = tempfile::tempdir().expect("tempdir");
    let ext = tmp.path().join("ext");
    std::fs::create_dir(&ext).expect("mkdir ext");
    for i in 0..5 {
        std::fs::write(ext.join(format!("m{i}.rs")), b"struct M;").expect("write");
    }
    let ext = Arc::new(ext);

    let mut handles = Vec::new();
    for _ in 0..8 {
        let ext = Arc::clone(&ext);
        handles.push(tokio::spawn(async move {
            let out: std::collections::HashSet<String> = scan_extensions(&ext, 8, false, None, &[])
                .expect("scan")
                .iter()
                .map(|dm| dm.canonical_id.clone())
                .collect();
            out
        }));
    }
    let expected: std::collections::HashSet<String> = (0..5).map(|i| format!("m{i}")).collect();
    for h in handles {
        let r = h.await.expect("task join");
        assert_eq!(r, expected);
    }
}

// ---------------------------------------------------------------------------
// A-D-005: DefaultDiscoverer wires the 8-stage pipeline through Registry
// ---------------------------------------------------------------------------

#[tokio::test]
async fn default_discoverer_via_registry_raises_config_not_found_on_missing_root() {
    let registry = Arc::new(Registry::new());
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    let roots = vec![missing.to_string_lossy().into_owned()];
    let discoverer = DefaultDiscoverer::new();

    let err = discoverer
        .register_into(&registry, &roots)
        .await
        .expect_err("missing root should error");
    assert_eq!(
        err.code,
        apcore::errors::ErrorCode::official("CONFIG_NOT_FOUND")
    );
}

#[tokio::test]
async fn default_discoverer_via_registry_registers_factory_modules() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("greet.rs"), "// stub").unwrap();

    let factory: ModuleFactory = Arc::new(|_file| Ok(Some(probe_module())));

    let registry = Arc::new(Registry::new());
    let roots = vec![tmp.path().to_string_lossy().into_owned()];

    let count = DefaultDiscoverer::new()
        .with_factory(factory)
        .register_into(&registry, &roots)
        .await
        .unwrap();
    assert_eq!(count, 1, "exactly one module discovered");
    assert!(registry.get("greet").unwrap().is_some());
}

#[tokio::test]
async fn registry_discover_passes_the_extension_roots() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("greet.rs"), "// stub").unwrap();

    let registry = Registry::new();
    let roots = vec![tmp.path().to_string_lossy().into_owned()];
    let discoverer = DefaultDiscoverer::new().with_factory(Arc::new(|_| Ok(Some(probe_module()))));
    let count = discoverer.register_into(&registry, &roots).await.unwrap();
    assert_eq!(count, 1);
    assert!(registry.has("greet"));
}

#[tokio::test]
async fn a_default_discoverer_without_a_factory_does_not_discover_nothing_silently() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("greet.rs"), "// stub").unwrap();

    let registry = Registry::new();
    let roots = vec![tmp.path().to_string_lossy().into_owned()];
    let discoverer = DefaultDiscoverer::new();
    let err = discoverer
        .register_into(&registry, &roots)
        .await
        .expect_err("a file no factory can instantiate must be reported");
    assert_eq!(err.code, ErrorCode::ModuleLoadError);
}

#[tokio::test]
async fn discovered_dependencies_survive_registration() {
    let tmp = tempfile::tempdir().unwrap();
    for module in ["consumer", "provider"] {
        std::fs::write(
            tmp.path().join(format!("{module}.rs")),
            "// discovered stub",
        )
        .unwrap();
    }
    std::fs::write(
        tmp.path().join("consumer_meta.yaml"),
        "dependencies:\n  - module_id: provider\n    version: ^1.0.0\n    optional: true\n",
    )
    .unwrap();

    let registry = Registry::new();
    let roots = vec![tmp.path().to_string_lossy().into_owned()];
    let discoverer = DefaultDiscoverer::new().with_factory(Arc::new(|_| Ok(Some(probe_module()))));
    assert_eq!(
        discoverer.register_into(&registry, &roots).await.unwrap(),
        2
    );

    let consumer = registry.get_definition("consumer").unwrap().unwrap();
    assert_eq!(consumer.dependencies.len(), 1);
    assert_eq!(consumer.dependencies[0].module_id, "provider");
    assert_eq!(consumer.dependencies[0].version_constraint, "^1.0.0");
    assert!(consumer.dependencies[0].optional);
}

// -------------------------------------------------------------------------
// DiscoveredFile
// -------------------------------------------------------------------------

#[test]
fn discovered_file_serializes_and_deserializes() {
    let df = DiscoveredFile {
        file_path: PathBuf::from("/modules/math/add.rs"),
        canonical_id: "math.add".to_string(),
        meta_path: Some(PathBuf::from("/modules/math/add_meta.yaml")),
        namespace: Some("math".to_string()),
    };

    let json = serde_json::to_string(&df).expect("should serialize");
    let restored: DiscoveredFile = serde_json::from_str(&json).expect("should deserialize");

    assert_eq!(restored.canonical_id, "math.add");
    assert_eq!(restored.namespace.as_deref(), Some("math"));
    assert!(restored.meta_path.is_some());
}

#[test]
fn discovered_file_optional_fields_default_correctly() {
    let json_str = r#"{
        "file_path": "/modules/add.rs",
        "canonical_id": "add"
    }"#;
    let df: DiscoveredFile = serde_json::from_str(json_str).expect("should deserialize");
    assert!(df.meta_path.is_none());
    assert!(df.namespace.is_none());
}

#[tokio::test]
async fn discovery_that_derives_an_ephemeral_id_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let fixture: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixture_path("discovery_ephemeral_modules.json")).unwrap(),
    )
    .unwrap();
    let case = &fixture["test_cases"][0];
    for operation in case["input"]["operations"].as_array().unwrap() {
        let path = tmp
            .path()
            .join(operation["file"].as_str().unwrap())
            .with_extension("rs");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "pub struct Tool;").unwrap();
    }

    let registry = Registry::new();
    let roots = vec![tmp.path().to_string_lossy().into_owned()];
    let discoverer = DefaultDiscoverer::new().with_factory(Arc::new(|_| Ok(Some(probe_module()))));
    let error = discoverer
        .register_into(&registry, &roots)
        .await
        .unwrap_err();
    assert_eq!(
        serde_json::json!(error.code),
        case["expected"]["error_code"]
    );
    assert_eq!(
        serde_json::json!(registry.module_ids()),
        case["expected"]["events"]
    );
}
