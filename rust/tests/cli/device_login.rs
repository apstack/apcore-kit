use std::process::Command;

#[test]
fn login_needs_no_extensions_directory() {
    let project = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .current_dir(project.path())
        .env("APCORE_CLI_APCLI", "1")
        .args(["apcli", "login", "--no-browser"])
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(apcore_kit::cli::EXIT_CONFIG_NOT_FOUND)
    );
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Set auth.device in apcore.yaml"));
}

#[test]
fn login_help_and_global_flags_work_without_module_directory() {
    let project = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .current_dir(project.path())
        .env("APCORE_CLI_APCLI", "1")
        .args(["--extensions-dir", "missing", "apcli", "login", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("--no-browser"));

    let output = Command::new(env!("CARGO_BIN_EXE_apcore-cli"))
        .current_dir(project.path())
        .env("APCORE_CLI_APCLI", "1")
        .args(["--extensions-dir", "missing", "apcli", "list"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(apcore_kit::cli::EXIT_CONFIG_NOT_FOUND)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing"));
}
