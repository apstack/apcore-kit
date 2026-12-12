//! Shared fixture locator for the migrated `conformance/config` drivers.
//!
//! The fixtures moved into this repository (`conformance/config/`); the
//! drivers still read them in place rather than vendoring a second copy.
//!
//! Search order for `conformance/config/`:
//!   1. `$CONFORMANCE_SPEC_REPO` — a spec-repo root; `<root>/conformance/config`
//!      is used when it exists (CI and cross-repo runs).
//!   2. `conformance/config` in the staged or extracted crate.
//!   3. `../conformance/config` beside the `rust/` crate — the standard
//!      workspace layout.
//!
//! `$CONFORMANCE_FIXTURES` (a fixtures *directory*) is intentionally not
//! consulted: these fixtures live under a `config/` subdirectory whose name is
//! part of their identity, so a directory override cannot describe them
//! without also naming the subdirectory.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest.join("conformance").is_dir() {
        manifest
    } else {
        manifest
            .parent()
            .expect("rust/ has a parent (the repository root)")
            .to_path_buf()
    }
}

/// Locate the canonical `conformance/config/` directory.
///
/// A variable that is set but does not resolve panics rather than falling
/// through: silently reading different fixtures than the operator named is
/// worse than not running.
#[must_use]
pub fn fixtures_root() -> PathBuf {
    if let Ok(value) = std::env::var("CONFORMANCE_SPEC_REPO") {
        if !value.is_empty() {
            let dir = Path::new(&value).join("conformance").join("config");
            assert!(
                dir.is_dir(),
                "CONFORMANCE_SPEC_REPO={value} does not contain conformance/config/"
            );
            return dir;
        }
    }
    let dir = repo_root().join("conformance").join("config");
    assert!(
        dir.is_dir(),
        "Cannot find conformance/config/ at {}; set CONFORMANCE_SPEC_REPO \
         to the repository root if the fixtures live elsewhere",
        dir.display()
    );
    dir
}

/// Locate the canonical `schemas/` directory for fixture assertions that read
/// the schema source of truth.
#[must_use]
pub fn schemas_root() -> PathBuf {
    if let Ok(value) = std::env::var("CONFORMANCE_SPEC_REPO") {
        if !value.is_empty() {
            let dir = Path::new(&value).join("schemas");
            assert!(
                dir.is_dir(),
                "CONFORMANCE_SPEC_REPO={value} does not contain schemas/"
            );
            return dir;
        }
    }
    let dir = repo_root().join("schemas");
    assert!(dir.is_dir(), "Cannot find schemas/ at {}", dir.display());
    dir
}

/// Read and parse one fixture by its file name.
///
/// Callers pass the `.json` suffix so the fixture name in the driver is the
/// exact file name the coverage ledger looks for.
#[must_use]
pub fn load_fixture(name: &str) -> serde_json::Value {
    let path = fixtures_root().join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("{} parses: {error}", path.display()))
}

/// Path form of [`load_fixture`] for drivers that hand the fixture to a loader.
#[must_use]
pub fn fixture_path(name: &str) -> PathBuf {
    fixtures_root().join(name)
}
