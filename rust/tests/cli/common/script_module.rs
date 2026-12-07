use std::path::Path;

#[cfg(windows)]
const SCRIPT_FILENAME: &str = "run.cmd";
#[cfg(not(windows))]
const SCRIPT_FILENAME: &str = "run.sh";

pub(crate) fn write_script_module(
    module_dir: &Path,
    mut manifest: serde_json::Value,
    script: &str,
) {
    std::fs::create_dir_all(module_dir).expect("mkdir module dir");
    manifest["executable"] = serde_json::json!(SCRIPT_FILENAME);
    std::fs::write(module_dir.join("module.json"), manifest.to_string())
        .expect("write module.json");
    let script_path = module_dir.join(SCRIPT_FILENAME);
    std::fs::write(&script_path, script).expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod +x script");
    }
}

/// Use the example's schemas and real JSON-pipe behavior without requiring Bash on Windows.
pub(crate) fn math_add_extensions() -> tempfile::TempDir {
    let extensions = tempfile::tempdir().expect("tempdir");
    let manifest = serde_json::from_str(include_str!(
        "../../../examples/cli/extensions/math/add/module.json"
    ))
    .unwrap();
    #[cfg(not(windows))]
    let script = include_str!("../../../examples/cli/extensions/math/add/run.sh");
    #[cfg(windows)]
    let script = concat!(
        "@echo off\r\n",
        "python -c \"import json, sys; d = json.load(sys.stdin); print(json.dumps({'sum': int(d['a']) + int(d['b'])}))\"\r\n",
    );
    write_script_module(&extensions.path().join("math/add"), manifest, script);
    extensions
}
