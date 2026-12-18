//! Shared fixture locator for the migrated `conformance/runtime` drivers.
//!
//! Search order for `conformance/runtime/`:
//!   1. `$CONFORMANCE_RUNTIME_FIXTURES` — an explicit runtime fixtures directory.
//!   2. `$CONFORMANCE_SPEC_REPO` — a spec-repo root; `<root>/conformance/runtime`.
//!   3. `APCORE_KIT_FIXTURE_ROOT` (set by `build.rs`) — the repository checkout.
//!
//! A variable that is set but does not resolve panics rather than silently
//! reading a different directory than the operator named.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::Value;

fn repo_fixtures() -> PathBuf {
    PathBuf::from(env!("APCORE_KIT_FIXTURE_ROOT")).join("conformance/runtime")
}

#[must_use]
pub fn fixtures_root() -> PathBuf {
    if let Ok(value) = std::env::var("CONFORMANCE_RUNTIME_FIXTURES") {
        if !value.is_empty() {
            let dir = PathBuf::from(value.clone());
            assert!(
                dir.is_dir(),
                "CONFORMANCE_RUNTIME_FIXTURES={value} is not a directory"
            );
            return dir;
        }
    }
    if let Ok(value) = std::env::var("CONFORMANCE_SPEC_REPO") {
        if !value.is_empty() {
            let dir = Path::new(&value).join("conformance").join("runtime");
            assert!(
                dir.is_dir(),
                "CONFORMANCE_SPEC_REPO={value} does not contain conformance/runtime/"
            );
            return dir;
        }
    }
    repo_fixtures()
}

#[must_use]
pub fn load_fixture(name: &str) -> Value {
    let path = fixtures_root().join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("{} parses as JSON: {error}", path.display()))
}
