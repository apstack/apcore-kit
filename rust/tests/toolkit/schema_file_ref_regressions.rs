//! Filesystem reference resolution and configured Core depth and cycle limits.

use apcore::errors::ErrorCode;
use apcore_kit::toolkit::FileRefResolver as RefResolver;
use serde_json::json;
use std::path::{Path, PathBuf};

fn write(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, body).unwrap();
    p
}

// ---------------------------------------------------------------------------
// W1 — cross-file `$ref` formats required by PROTOCOL_SPEC §4.11
// ---------------------------------------------------------------------------

/// `apcore://<dotted.module.id>/<Target>` must resolve under the schemas root.
/// The canonical form was entirely absent — `lookup_ref` only handled
/// in-document `#` pointers and exact-string registered URIs.
#[test]
fn w1_canonical_apcore_ref_resolves_under_schemas_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "common/types/error.schema.yaml",
        "definitions:\n  ErrorDetail:\n    type: object\n    properties:\n      code: {type: string}\n",
    );

    let resolver = RefResolver::new().with_schemas_dir(root);
    let schema = json!({
        "type": "object",
        "properties": {
            "error": { "$ref": "apcore://common.types.error/ErrorDetail" }
        }
    });
    let out = resolver
        .resolve(&schema)
        .expect("canonical $ref must resolve");
    assert_eq!(
        out["properties"]["error"]["properties"]["code"]["type"],
        json!("string")
    );
}

/// The relative cross-file form with a `#` fragment. The fragment was never
/// split off, so even registering the bare file path could not match.
#[test]
fn w1_relative_cross_file_ref_with_fragment_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "common/error.schema.yaml",
        "definitions:\n  ErrorDetail:\n    type: object\n    properties:\n      msg: {type: string}\n",
    );
    let entry = write(
        root,
        "executor/validator.schema.yaml",
        "type: object\nproperties:\n  err:\n    $ref: \"../common/error.schema.yaml#/definitions/ErrorDetail\"\n",
    );

    let doc: serde_json::Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(&entry).unwrap()).unwrap();
    let resolver = RefResolver::new()
        .with_schemas_dir(root)
        .with_current_file(&entry);
    let out = resolver.resolve(&doc).expect("relative $ref must resolve");
    assert_eq!(
        out["properties"]["err"]["properties"]["msg"]["type"],
        json!("string")
    );
}

/// A reference that escapes the schemas root must be rejected, not followed.
#[test]
fn w1_cross_file_ref_outside_schemas_root_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("schemas");
    std::fs::create_dir_all(&root).unwrap();
    write(dir.path(), "outside.schema.yaml", "type: object\n");
    let entry = write(
        &root,
        "entry.schema.yaml",
        "type: object\nproperties:\n  x:\n    $ref: \"../outside.schema.yaml\"\n",
    );

    let doc: serde_json::Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(&entry).unwrap()).unwrap();
    let err = RefResolver::new()
        .with_schemas_dir(&root)
        .with_current_file(&entry)
        .resolve(&doc)
        .expect_err("a $ref escaping the schemas root must be rejected");
    assert_eq!(err.code, ErrorCode::SchemaNotFound);
    assert!(
        err.message.contains("escapes configured schemas root"),
        "error must name the containment violation: {}",
        err.message
    );
}

/// Without a schemas root, a cross-file reference must fail loudly rather than
/// resolve against an arbitrary directory.
#[test]
fn w1_cross_file_ref_without_schemas_root_is_rejected() {
    let resolver = RefResolver::new();
    let schema = json!({ "$ref": "apcore://common.types.error/ErrorDetail" });
    let err = resolver.resolve(&schema).unwrap_err();
    assert_eq!(err.code, ErrorCode::SchemaNotFound);
}

#[test]
fn cross_file_chain_is_subject_to_core_depth_limit() {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..80 {
        let next = if index == 79 {
            "type: string".to_string()
        } else {
            format!("$ref: './chain-{}.schema.yaml'", index + 1)
        };
        write(dir.path(), &format!("chain-{index}.schema.yaml"), &next);
    }

    let resolver = RefResolver::with_max_depth(8).with_schemas_dir(dir.path());
    let error = resolver
        .resolve(&json!({"$ref": "./chain-0.schema.yaml"}))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaMaxDepthExceeded);
}

#[test]
fn cross_file_alias_cycle_is_subject_to_core_cycle_detection() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "first.schema.yaml",
        "$ref: './second.schema.yaml'",
    );
    write(
        dir.path(),
        "second.schema.yaml",
        "$ref: './first.schema.yaml'",
    );

    let resolver = RefResolver::new().with_schemas_dir(dir.path());
    let error = resolver
        .resolve(&json!({"$ref": "./first.schema.yaml"}))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaCircularRef);
}

// ---------------------------------------------------------------------------
// W3 — a `#/…` pointer inside an external schema must rebase on that document
// ---------------------------------------------------------------------------

/// The `root` used to be threaded unchanged into the resolved external
/// document, so `#/definitions/Inner` written *inside* `other.schema.yaml` was
/// looked up in the CALLING document's tree. JSON Schema 2020-12 §8.2 requires
/// the rebase; apcore-python and apcore-typescript compute a per-hop
/// `effective_file` precisely to avoid this.
#[test]
fn w3_pointer_inside_external_schema_resolves_in_that_document() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "other.schema.yaml",
        "definitions:\n  Outer:\n    type: object\n    properties:\n      inner: {$ref: \"#/definitions/Inner\"}\n  Inner:\n    type: string\n    const: from-external\n",
    );
    // The CALLING document also defines `Inner`, with a different value. If the
    // root were not rebased, the external `#/definitions/Inner` would pick this
    // one up.
    let entry = write(
        root,
        "entry.schema.yaml",
        "type: object\ndefinitions:\n  Inner:\n    type: string\n    const: from-caller\nproperties:\n  outer:\n    $ref: \"./other.schema.yaml#/definitions/Outer\"\n",
    );

    let doc: serde_json::Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(&entry).unwrap()).unwrap();
    let out = RefResolver::new()
        .with_schemas_dir(root)
        .with_current_file(&entry)
        .resolve(&doc)
        .expect("cross-file resolution must succeed");
    assert_eq!(
        out["properties"]["outer"]["properties"]["inner"]["const"],
        json!("from-external"),
        "a `#/…` pointer inside an external schema must resolve in that schema's tree"
    );
}

// ---------------------------------------------------------------------------
// W2 — `SchemaLoader` must actually invoke `RefResolver`
// ---------------------------------------------------------------------------

mod w2 {
    use super::{write, ErrorCode};
    use apcore_kit::config::Config;
    use apcore_kit::toolkit::SchemaLoader;

    fn config_with(schema_root: &std::path::Path, max_ref_depth: u64) -> Config {
        let mut config = Config::default();
        config
            .set(
                "schema.root",
                serde_json::json!(schema_root.to_string_lossy()),
            )
            .unwrap();
        config
            .set("schema.max_ref_depth", serde_json::json!(max_ref_depth))
            .unwrap();
        config
    }

    /// Nothing on the Rust load path resolved `$ref`, so a `$ref` → `$ref`
    /// cycle in a schema file loaded fine and only blew up later (or never).
    /// apcore-python (`loader.py`) and apcore-typescript (`loader.ts`) both
    /// wire the resolver into the loader.
    #[test]
    fn w2_loader_raises_circular_ref_at_load_time() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "bad/cycle.schema.yaml",
            "$ref: \"#/$defs/a\"\n$defs:\n  a: {$ref: \"#/$defs/b\"}\n  b: {$ref: \"#/$defs/a\"}\n",
        );
        let config = config_with(dir.path(), 32);
        let mut loader = SchemaLoader::with_config(&config, None);
        let err = loader
            .load("bad.cycle")
            .expect_err("a $ref -> $ref cycle must be rejected at load time");
        assert_eq!(err.code, ErrorCode::SchemaCircularRef);
    }

    /// `schema.max_ref_depth` was silently inert: `with_max_depth` /
    /// `max_depth()` had no caller anywhere on the load path.
    #[test]
    fn w2_loader_honours_schema_max_ref_depth() {
        let dir = tempfile::tempdir().unwrap();
        // A well-formed chain of 4 hops: root -> a -> b -> c -> leaf.
        write(
            dir.path(),
            "deep/chain.schema.yaml",
            "$ref: \"#/$defs/a\"\n$defs:\n  a: {$ref: \"#/$defs/b\"}\n  b: {$ref: \"#/$defs/c\"}\n  c: {type: string}\n",
        );

        let generous = config_with(dir.path(), 32);
        let mut loader = SchemaLoader::with_config(&generous, None);
        assert_eq!(loader.max_ref_depth(), 32);
        loader
            .load("deep.chain")
            .expect("a 3-hop chain fits inside max_ref_depth=32");

        let tight = config_with(dir.path(), 2);
        let mut loader = SchemaLoader::with_config(&tight, None);
        assert_eq!(loader.max_ref_depth(), 2);
        let err = loader
            .load("deep.chain")
            .expect_err("the same chain must exceed max_ref_depth=2");
        assert_eq!(err.code, ErrorCode::SchemaMaxDepthExceeded);
    }

    /// A plain schema with a resolvable local `$ref` still loads and is
    /// dereferenced — the fix must not reject the happy path.
    #[test]
    fn w2_loader_inlines_resolvable_local_refs() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "ok/simple.schema.yaml",
            "module_id: ok.simple\ndescription: simple\ninput_schema:\n  type: object\n  properties:\n    name: {$ref: \"#/$defs/name\"}\noutput_schema: {type: object}\n$defs:\n  name: {type: string}\n",
        );
        let config = config_with(dir.path(), 32);
        let mut loader = SchemaLoader::with_config(&config, None);
        let def = loader.load("ok.simple").expect("must load");
        assert_eq!(def.input_schema["properties"]["name"]["type"], "string");
    }
}
