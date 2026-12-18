//! apcore-cli — Command-line interface for apcore modules.
//!
//! Automatic MCP Server & OpenAI Tools Bridge for apcore — zero code changes required.
//!
//! Library root: re-exports the user-facing public API items.
//! Protocol spec: FE-01 through FE-13 plus SEC-01 through SEC-04.
//!
//! See the apcore-cli docs repo for the authoritative feature spec and tech design.

// `ModuleExecutionError` carries `apcore::errors::ModuleError` by value on its
// passthrough variant, deliberately: `cli::map_module_error_to_exit_code` reads
// the underlying `ErrorCode` to keep the exit-code taxonomy identical between
// the `--sandbox` and direct execution paths, and stringifying or boxing it
// would either lose that or change a public enum. apcore-rust suppresses the
// same lint at its own crate root for the same reason ("ModuleError is
// intentionally large (rich structured error for an SDK); boxing it everywhere
// would change the public API"), so this mirrors the decision of the crate that
// owns the type rather than making a different one downstream.
#![allow(clippy::result_large_err)]

#[cfg(feature = "cli-host")]
pub mod acl_cmd;
#[cfg(feature = "cli-host")]
pub mod acl_loader;
pub mod approval;
pub mod builtin_group;
#[allow(clippy::module_inception)] // Preserve the CLI adapter's public cli module.
pub mod cli;
#[cfg(feature = "cli-host")]
pub mod config;
pub mod discovery;
pub mod display_helpers;
pub mod exit;
pub mod exposure;
#[cfg(feature = "cli-host")]
pub mod fs_discoverer;
pub mod identity;
#[cfg(feature = "cli-host")]
pub mod init_cmd;
#[cfg(feature = "cli-host")]
pub mod openapi_cmd;
#[cfg(feature = "cli-host")]
pub mod openapi_source;
pub mod output;
pub mod ref_resolver;
pub mod schema_parser;
pub mod security;
pub mod shell;
pub mod strategy;
#[cfg(feature = "cli-host")]
pub mod system_cmd;
pub mod system_usage;
pub mod validate;

// Internal sandbox runner — not part of the public API surface, but must be
// pub so the binary entry point (main.rs) can invoke run_sandbox_subprocess().
#[doc(hidden)]
pub mod sandbox_runner;

// Exit codes as defined in the API contract.
pub const EXIT_SUCCESS: i32 = 0;
pub const EXIT_MODULE_EXECUTE_ERROR: i32 = 1;
pub const EXIT_INVALID_INPUT: i32 = 2;
pub const EXIT_MODULE_NOT_FOUND: i32 = 44;
// A dependency that cannot be found or whose version does not satisfy the
// declared range is a module-resolution failure, so it shares 44 with
// MODULE_NOT_FOUND. Named separately to mirror `EXIT_DEPENDENCY_*` in
// apcore-cli-python and `DEPENDENCY_*` in apcore-cli-typescript.
pub const EXIT_DEPENDENCY_NOT_FOUND: i32 = 44;
pub const EXIT_DEPENDENCY_VERSION_MISMATCH: i32 = 44;
pub const EXIT_SCHEMA_VALIDATION_ERROR: i32 = 45;
pub const EXIT_APPROVAL_DENIED: i32 = 46;
pub const EXIT_CONFIG_NOT_FOUND: i32 = 47;
// FE-14 §6.1: `ACL_RULE_ERROR` is a real apcore `ErrorCode` that no SDK's exit
// map carried, so a malformed ACL file fell through to the generic 1 —
// indistinguishable from "the module ran and failed". 47 (CONFIG_INVALID) is
// correct rather than 77: the ACL could not be *read*, which is a
// configuration fault, not a denial. 77 stays reserved for an actual access
// decision, or scripts branching on it would misreport a broken config as a
// permissions problem.
pub const EXIT_ACL_RULE_ERROR: i32 = 47;
pub const EXIT_SCHEMA_CIRCULAR_REF: i32 = 48;
pub const EXIT_POLICY_EVALUATION_ERROR: i32 = 75;
pub const EXIT_ACL_DENIED: i32 = 77;
// Config Bus errors (apcore >= 0.15.0)
// All four namespace/env errors share exit code 78 per protocol spec —
// the spec groups them into a single "config namespace error" category.
pub const EXIT_CONFIG_NAMESPACE_RESERVED: i32 = 78;
pub const EXIT_CONFIG_MOUNT_ERROR: i32 = 66;
pub const EXIT_CONFIG_BIND_ERROR: i32 = 65;
pub const EXIT_ERROR_FORMATTER_DUPLICATE: i32 = 70;
pub const EXIT_SIGINT: i32 = 130;

// ---------------------------------------------------------------------------
// FE-13 apcli subcommand dispatcher (§4.9)
// ---------------------------------------------------------------------------

/// Subcommand names that are registered regardless of the resolved visibility
/// mode's include/exclude filter. `exec` is the documented always-registered
/// escape hatch (spec §4.9) so downstream callers can always invoke modules
/// by ID even when the apcli group is configured with a minimal surface.
pub const APCLI_ALWAYS_REGISTERED: &[&str] = &["exec"];

/// Central dispatcher for the apcli subcommands available in the current build.
/// Walks a fixed registration table and honors [`ApcliGroup::resolve_visibility`] for
/// include/exclude modes. Under `"all"` or `"none"` all available subcommands are
/// registered (spec §4.9 registration rules table); under `"include"` only
/// listed subcommands + [`APCLI_ALWAYS_REGISTERED`]; under `"exclude"` all
/// except listed + [`APCLI_ALWAYS_REGISTERED`]. The complete standalone
/// command set requires the `cli-host` feature.
///
/// * `apcli_group` — the `apcli` clap [`Command`](clap::Command) to receive
///   subcommands.
/// * `cfg` — the resolved apcli visibility configuration.
/// * `prog_name` — kept for source-level Python/TS parity. Audit D9-W5
///   (2026-05-08) dropped the `prog_name` argument from
///   `register_completion_command` — the static clap-derived builder has no
///   place to thread it; the program name is consumed at dispatch time by
///   `cmd_completion` instead. The argument is retained on this outer
///   function so call sites do not break and so future per-subcommand
///   registrars that DO take `prog_name` (e.g. for help-text customisation)
///   can pick it up without another signature churn.
///
/// Returns the updated command with registered subcommands attached.
pub fn register_apcli_subcommands(
    apcli_group: clap::Command,
    cfg: &ApcliGroup,
    prog_name: &str,
) -> clap::Command {
    type Registrar = Box<dyn FnOnce(clap::Command) -> clap::Command>;

    let _ = prog_name; // see doc-comment above (audit D9-W5).
    let table: Vec<(&'static str, Registrar)> = vec![
        ("list", Box::new(discovery::register_list_command)),
        ("describe", Box::new(discovery::register_describe_command)),
        ("exec", Box::new(discovery::register_exec_command)),
        ("validate", Box::new(validate::register_validate_command)),
        #[cfg(feature = "cli-host")]
        ("init", Box::new(init_cmd::register_init_command)),
        #[cfg(feature = "cli-host")]
        ("health", Box::new(system_cmd::register_health_command)),
        #[cfg(feature = "cli-host")]
        ("usage", Box::new(system_cmd::register_usage_command)),
        #[cfg(feature = "cli-host")]
        ("enable", Box::new(system_cmd::register_enable_command)),
        #[cfg(feature = "cli-host")]
        ("disable", Box::new(system_cmd::register_disable_command)),
        #[cfg(feature = "cli-host")]
        ("reload", Box::new(system_cmd::register_reload_command)),
        #[cfg(feature = "cli-host")]
        ("config", Box::new(system_cmd::register_config_command)),
        ("completion", Box::new(shell::register_completion_command)),
        (
            "describe-pipeline",
            Box::new(strategy::register_pipeline_command),
        ),
        // FE-14: `acl` requires the executor at dispatch time but not at
        // registration time, so it is a plain builder row like the rest. It is
        // NOT in `APCLI_ALWAYS_REGISTERED` — under `mode: include` it
        // registers only when explicitly listed (spec §4.10).
        #[cfg(feature = "cli-host")]
        ("acl", Box::new(acl_cmd::register_acl_command)),
        // FE-15a: `openapi` needs neither registry nor executor — it reads a
        // document and writes files (spec §4.7).
        #[cfg(feature = "cli-host")]
        ("openapi", Box::new(openapi_cmd::register_openapi_command)),
        #[cfg(feature = "cli-host")]
        (
            "login",
            Box::new(security::device_login::register_login_command),
        ),
    ];

    // The six system subcommands register atomically: either all appear (the
    // executor exposes `system.health.summary`) or none do. Partial registration
    // is a cross-SDK parity bug (apcore-cli usability-enhancements.md
    // §register_system_commands). Availability is probed by the binary and
    // published via `set_system_modules_available`; it defaults to true so this
    // building-block composer keeps registering the full set unless told
    // otherwise. Mirrors apcore-cli-python factory.py `system_available` gating
    // and the apcore-cli-typescript registration probe.
    const SYSTEM_COMMANDS: [&str; 6] = ["health", "usage", "enable", "disable", "reload", "config"];
    let system_available = cli::is_system_modules_available();

    let mode = cfg.resolve_visibility();
    let mut cmd = apcli_group;
    for (name, registrar) in table {
        let should_register = match mode {
            // mode:"none" still registers all subcommands — the group itself
            // is hidden but subcommands remain individually reachable
            // (spec §4.6 / §4.9 hidden-but-reachable).
            "all" | "none" => true,
            _ => APCLI_ALWAYS_REGISTERED.contains(&name) || cfg.is_subcommand_included(name),
        };
        // System-module gating: skip the six system subcommands atomically when
        // system modules are unavailable (e.g. the standalone binary's executor
        // has no `system.*` modules registered).
        if SYSTEM_COMMANDS.contains(&name) && !system_available {
            continue;
        }
        if should_register {
            cmd = registrar(cmd);
        }
    }
    cmd
}

// ---------------------------------------------------------------------------
// Crate-root re-exports (USER-FACING API only)
// ---------------------------------------------------------------------------
//
// Per audit D9-005, the crate-root pub-use surface was trimmed from ~110 → ~40
// items in v0.6.x. Internal command-builder helpers (register_*,
// describe_pipeline_command, validate_command, generate_grouped_*_completion,
// build_synopsis, generate_man_page) are now `pub(crate)` at the module level
// — they are only consumed by lib.rs's per-subcommand registrar table and the
// in-crate test suite. The dispatch_* fns in `system_cmd` and `strategy`
// remain `pub` because the binary entry-point in main.rs calls them via the
// full path (`crate::cli::system_cmd::dispatch_health`, etc.) and main.rs is
// a separate binary crate.
//
// **No `create_cli` / `run_with_config` factory in Rust** (cross-SDK parity
// note from audit D1-005, 2026-04-26; updated D1-006 follow-up 2026-05-07):
// Python exposes `apcore_cli.create_cli` and TypeScript exposes `createCli`
// from `apcore-cli`; Rust intentionally has no equivalent factory. The
// high-level `CliConfig` / `run_with_config` embedding API was removed in
// v0.7.0 (D9-001/002) — it never had a working dispatch loop. An embedding
// API will be reintroduced when actually implemented; until then,
// downstream Rust users invoke the binary directly or compose the
// per-subcommand registrars (e.g., `register_completion_command`) onto a
// `clap::Command` they own and run modules via `dispatch_module_with_result`.
//
// Cross-SDK parity gap (tracked, not a bug): Python `create_cli` and
// TypeScript `createCli` both accept an `allowed_prefixes` / `allowedPrefixes`
// safety knob (toolkit RegistryWriter prefix allowlist). Rust currently has
// no equivalent because the entry point that would host it does not exist.
// When the Rust embedding API is reintroduced, `allowed_prefixes` should be
// added at the same time (mirror the Python `factory.py:78` and TypeScript
// `CreateCliOptions.allowedPrefixes` semantics). Recorded in
// `apcore-cli/docs/features/core-dispatcher.md` Cross-SDK API surface
// appendix as a known parity gap.
//
// Cross-SDK parity gap (tracked, not a bug; 2026-05-08): Python
// `create_cli(builtin_group_name="apcli")` and TypeScript `createCli({
// builtinGroupName: "apcli" })` both accept a kwarg/option to rename the
// built-in command group from the default "apcli" to a custom namespace
// (e.g. downstream branded CLIs that prefer `mycorp-cli admin health` over
// `mycorp-cli apcli health`). Rust currently has no equivalent because the
// entry point that would host it does not exist. When the Rust embedding
// API is reintroduced, an equivalent should be added at the same time:
// either as a builder method on the future `CliConfig` (e.g.
// `with_builtin_group_name("admin")`) or as a parameter on the future
// factory function. Implementation requirements: validate the name against
// `^[a-z][a-z0-9_-]*$`, plumb it through the apcli sub-group construction,
// and surface it via a `builtin_group_name()` accessor on the resulting
// `CliConfig` so collision checks at the registry-driven dispatch layer
// see the resolved name. The static `BUILTIN_GROUP_NAME = "apcli"` const
// in `cli.rs` and `RESERVED_FLAG_NAMES` should become per-instance state
// once the API exists.

// ACL governance (FE-14)
#[cfg(feature = "cli-host")]
pub use acl_cmd::{
    acl_command, check_exit_code, register_acl_command, status_exit_code, validate_exit_code,
};
#[cfg(feature = "cli-host")]
pub use acl_loader::{
    acl_audit_enabled, acl_audit_include_denied, acl_audit_record, install_acl_audit_logger,
    load_cli_acl, load_cli_acl_with_audit, resolve_acl_file, resolve_acl_root, AclAuditRecord,
    ACL_AUDIT_ENABLED_ENV, ACL_AUDIT_FIELDS, ACL_AUDIT_INCLUDE_DENIED_ENV, ACL_ROOT_ENV,
};
pub use identity::{
    cli_identity, delegated_gate_context, identity_context, set_cli_identity, CliIdentity,
    DEFAULT_IDENTITY_ID, DEFAULT_IDENTITY_TYPE,
};

// OpenAPI import (FE-15a)
#[cfg(feature = "cli-host")]
pub use openapi_cmd::{openapi_command, register_openapi_command};
#[cfg(feature = "cli-host")]
pub use openapi_source::{
    detect_effective_proxy_hazards, detect_proxy_hazards, load_openapi_source,
    EffectiveProxyHazard, EffectiveProxyHazardKind, Hazard, OpenApiInputLocation,
    OpenApiSourceError, DEFAULT_OPENAPI_TIMEOUT_SECS,
};

// Approval gate (FE-04 + FE-11 §3.5)
pub use approval::{
    check_approval, ApprovalDeniedError, ApprovalError, ApprovalResult, ApprovalStatus,
    ApprovalTimeoutError, CliApprovalHandler,
};

// Built-in command group (FE-13)
pub use builtin_group::{
    effective_reserved_group_names, is_reserved_group_name, set_reserved_group_names,
    validate_builtin_group_name, ApcliConfig, ApcliGroup, ApcliGroupError, ApcliMode,
    DEFAULT_BUILTIN_GROUP_NAME,
};

// Core dispatcher (FE-01)
#[cfg(feature = "cli-host")]
pub use cli::dispatch_module;
pub use cli::{
    build_module_command, build_module_command_with_limit, collect_input,
    collect_input_from_reader, dispatch_module_with_options, dispatch_module_with_result,
    get_docs_url, is_all_options_help, is_system_modules_available, set_all_options_help,
    set_audit_logger, set_docs_url, set_executables, set_system_modules_available,
    validate_module_id, CliError, DispatchFailure, DispatchOptions, ErrorStream,
};
pub use exit::{exit_with, get_exit_handler, set_exit_handler, ExitHandler};

// FE-13 retires `cli::BUILTIN_COMMANDS`. Downstream consumers that pinned to
// the old symbol continue to compile via the deprecated alias on `cli::` for
// one MINOR cycle; the re-export at the crate root is dropped.
pub use builtin_group::{APCLI_SUBCOMMAND_NAMES, RESERVED_GROUP_NAMES};

// Config resolution (FE-07)
#[cfg(feature = "cli-host")]
pub use config::ConfigResolver;

// Discovery + Registry providers (FE-03 / FE-09)
//
// Audit D9-W3 (2026-05-08): `register_discovery_commands` was deleted (zero
// production callers; FE-13 routes attach `list`/`describe`/`exec`
// individually under the `apcli` group). `cmd_list` was demoted to
// `pub(crate)` since it is a thin in-tree wrapper over `cmd_list_enhanced`.
pub use discovery::{
    cmd_describe, cmd_list_enhanced, register_describe_command, register_exec_command,
    register_list_command, ApCoreRegistryProvider, DiscoveryError, ListOptions, RegistryProvider,
};

// Test utilities — available behind the `test-support` feature.
// Gated behind cfg(test) for unit tests and the test-support feature for
// integration tests. Excluded from production builds.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use discovery::{mock_module, MockRegistry};

// Display overlay helpers (FE-09)
pub use display_helpers::{get_cli_display_fields, get_display};

// Module exposure filtering (FE-12)
pub use exposure::ExposureFilter;

// Filesystem discoverer (FE-03)
#[cfg(feature = "cli-host")]
pub use fs_discoverer::FsDiscoverer;

// Init command (FE-10)
#[cfg(feature = "cli-host")]
pub use init_cmd::{handle_init, init_command, register_init_command};

// Output formatting (FE-08)
pub use output::{format_exec_result, format_module_detail, format_module_list, resolve_format};

// Schema $ref resolver (FE-02)
pub use ref_resolver::resolve_refs;

// JSON Schema → clap argument generator (FE-02)
pub use schema_parser::{
    extract_help_with_limit, reconvert_enum_values, schema_to_clap_args,
    schema_to_clap_args_with_limit, BoolFlagPair, SchemaArgs, SchemaParserError, HELP_TEXT_MAX_LEN,
    RESERVED_PROPERTY_NAMES,
};

// Security primitives (SEC-01..04)
pub use security::{
    AuditLogError, AuditLogger, ModuleExecutionError, ModuleNotFoundError, Sandbox,
    SchemaValidationError,
};
#[cfg(feature = "cli-host")]
pub use security::{AuthProvider, AuthenticationError, ConfigDecryptionError, ConfigEncryptor};

// Shell integration (FE-06): completion + man page builders.
// build_program_man_page is the user-facing full-program man entry point;
// per-command builders (cmd_completion, cmd_man, has_man_flag, completion_command)
// are kept for downstream embedders that build their own root command tree.
// Embedders compose them directly: each registers the corresponding subcommand
// onto a clap Command. The previous register_shell_commands wrapper was a
// 2-line passthrough with no production callers and was removed in v0.7.0
// (D9-003) — embedders should call register_completion_command and
// register_man_command directly.
pub use shell::{
    build_program_man_page, cmd_completion, cmd_man, completion_command, has_man_flag,
    register_completion_command, register_man_command, ShellError,
};

// FE-11 system commands constant (used by downstream consumers to inspect
// which command names are reserved by the system-management subset).
#[cfg(feature = "cli-host")]
pub use system_cmd::SYSTEM_COMMANDS;

// Per-subcommand registrars (FE-13). Demoted from `pub(crate)` to `pub` so
// downstream embedders that compose their own root command tree can attach
// individual built-in subcommands without re-implementing them. The
// `register_apcli_subcommands` umbrella above is the high-level composer;
// these entries are the building blocks Python/TS expose as
// `register_*_command` factories on the public API.
pub use strategy::register_pipeline_command;
#[cfg(feature = "cli-host")]
pub use system_cmd::{
    register_config_command, register_disable_command, register_enable_command,
    register_health_command, register_reload_command, register_usage_command,
};
pub use validate::register_validate_command;

#[cfg(all(test, feature = "cli-host"))]
mod tests {
    use super::*;

    /// Drift guard: the Registrar table built inside
    /// `register_apcli_subcommands` must cover every name in
    /// `APCLI_SUBCOMMAND_NAMES`. Adding a subcommand to one list without the
    /// other produces a silent mismatch that was previously invisible across
    /// three declaration sites.
    #[test]
    fn registrar_table_covers_all_apcli_subcommand_names() {
        // Drive visibility to "all" so every table entry is registered.
        let cfg = builtin_group::ApcliGroup::from_yaml(None, /*registry_injected*/ false);
        let root = clap::Command::new("root").about("drift-guard root");
        let built = register_apcli_subcommands(root, &cfg, "apcore-cli");
        let registered: Vec<&str> = built.get_subcommands().map(|s| s.get_name()).collect();
        for name in APCLI_SUBCOMMAND_NAMES {
            assert!(
                registered.contains(name),
                "APCLI_SUBCOMMAND_NAMES lists '{name}' but register_apcli_subcommands \
                 did not attach it — drift between builtin_group.rs constant and the \
                 Registrar table in lib.rs"
            );
        }
    }
}
