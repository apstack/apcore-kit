use std::env;
use std::path::{Path, PathBuf};

fn main() {
    let crate_root =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let checkout_root = crate_root.parent().unwrap_or(&crate_root);
    println!("cargo:rerun-if-changed=build.rs");

    // The published crate contains the same fixtures as the repository checkout.
    let fixture_root = if crate_root.join("conformance").is_dir() {
        &crate_root
    } else {
        checkout_root
    };
    println!(
        "cargo:rustc-env=APCORE_KIT_FIXTURE_ROOT={}",
        fixture_root.display()
    );

    if env::var_os("CARGO_FEATURE_CONFIG").is_some() {
        let schema_dir = if crate_root.join("schemas").is_dir() {
            crate_root.join("schemas")
        } else {
            checkout_root.join("schemas")
        };
        for file in [
            "apcore-config.schema.json",
            "sys-modules.schema.json",
            "defaults.schema.json",
        ] {
            println!("cargo:rerun-if-changed={}", schema_dir.join(file).display());
        }
        println!(
            "cargo:rustc-env=APCORE_KIT_CONFIG_SCHEMAS={}",
            schema_dir.display()
        );
    }

    // A default-feature `cargo package` must also reject an archive that
    // downstream consumers could not build with the `a2a` feature enabled.
    let explorer_path = Path::new("assets/a2a/explorer/index.html");
    let packaged = crate_root.join(explorer_path);
    let explorer = if packaged.is_file() {
        packaged
    } else {
        checkout_root.join(explorer_path)
    };
    assert!(
        explorer.is_file(),
        "Missing A2A Explorer asset at {}. Stage the release with scripts/stage-rust-release.py before packaging.",
        explorer.display()
    );
    println!("cargo:rerun-if-changed={}", explorer.display());
    if env::var_os("CARGO_FEATURE_A2A").is_some() {
        println!("cargo:rustc-env=APCORE_KIT_EXPLORER={}", explorer.display());
    }
}
