//! Caller identity assertions and context construction for CLI dispatch.

use std::sync::Mutex;

use apcore::acl_provider::EXTERNAL_CALLER;
use apcore::{Context, Identity};
use clap::{Arg, ArgAction, Command};
use serde_json::Value;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// The effective caller of a top-level CLI invocation.
///
/// apcore deliberately makes `Context::caller_id` unsettable by callers -- it
/// is managed exclusively by `Context::child()` -- so a top-level CLI call is
/// always `@external`. The CLI MUST NOT fabricate a `caller_id`; doing so
/// would let any user assume any module's identity by passing a flag (spec
/// section 4.3 / section 7 rule 2).
pub const DEFAULT_CALLER: &str = EXTERNAL_CALLER;

/// Default `Identity.type` when `--identity-id` is given without
/// `--identity-type`.
pub const DEFAULT_IDENTITY_TYPE: &str = "user";

/// Default `Identity.id` when `--role` or `--identity-type` is given without
/// `--identity-id`.
///
/// Spec section 4.3 permits the roles-only form, but apcore's `Identity`
/// requires an id, so the CLI supplies one. The `@` prefix follows apcore's
/// convention for synthetic principals (`@external`, `@system`) so the value
/// cannot be mistaken for a real user whose id happens to be `cli`.
///
/// This is `Identity.id`, **not** `caller_id`: it feeds no built-in condition
/// and gets no special pattern-matching treatment. The prefix is for
/// legibility and collision-avoidance only. Pinned across all three SDKs.
pub const DEFAULT_IDENTITY_ID: &str = "@cli";

/// Strategies whose step list omits the built-in `acl_check` gate. Passing one
/// of these with an ACL attached is a materially different event from running
/// with no rules at all, so it is warned about (spec section 6.2).
pub const ACL_BYPASSING_STRATEGIES: &[&str] = &["internal", "testing", "minimal"];

// ---------------------------------------------------------------------------
// Identity flags (section 4.3)
// ---------------------------------------------------------------------------

/// The unauthenticated caller assertion built from `--identity-id`,
/// `--identity-type` and `--role`.
///
/// These flags are **not authentication**. They are argv values, exactly like
/// `--caller` on `apcli acl check`, and they are useful for *evaluating* a
/// rule set locally. A deployment that needs the identity to be trustworthy
/// must supply it through FE-05 auth, not through argv (spec section 7 rule
/// 1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliIdentity {
    pub id: Option<String>,
    pub identity_type: Option<String>,
    pub roles: Vec<String>,
}

impl CliIdentity {
    /// `true` when none of the three flags was supplied, in which case no
    /// `Identity` is constructed at all and conditional rules keyed on `roles`
    /// or `identity_types` simply do not match.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.id.is_none() && self.identity_type.is_none() && self.roles.is_empty()
    }

    /// Build the apcore `Identity` this assertion describes.
    ///
    /// `Identity.id` falls back to [`DEFAULT_IDENTITY_ID`] when only `--role`
    /// or `--identity-type` was given, because apcore's `Identity` requires an
    /// id while spec section 4.3 permits the roles-only form. The sentinel is
    /// not a `caller_id` and grants nothing on its own.
    #[must_use]
    pub fn to_identity(&self) -> Identity {
        Identity::new(
            self.id
                .clone()
                .unwrap_or_else(|| DEFAULT_IDENTITY_ID.to_string()),
            self.identity_type
                .clone()
                .unwrap_or_else(|| DEFAULT_IDENTITY_TYPE.to_string()),
            self.roles.clone(),
            std::collections::HashMap::new(),
        )
    }
}

/// Process-global identity assertion, published once by the binary entry point
/// after argv is parsed and read by every path that builds a `Context`.
///
/// Mirrors the `AUDIT_LOGGER` / `ALL_OPTIONS_HELP` cells in `cli.rs`: the
/// value is decided once at startup and consulted from call sites that have no
/// other channel to receive it.
static CLI_IDENTITY: Mutex<Option<CliIdentity>> = Mutex::new(None);

/// Publish the identity assertion parsed from argv. `None` clears it.
pub fn set_cli_identity(identity: Option<CliIdentity>) {
    if let Ok(mut guard) = CLI_IDENTITY.lock() {
        *guard = identity.filter(|i| !i.is_empty());
    }
}

/// Read the published identity assertion, if any.
#[must_use]
pub fn cli_identity() -> Option<CliIdentity> {
    CLI_IDENTITY.lock().ok().and_then(|g| g.clone())
}

/// Build the `Context` the CLI hands to `Executor::call` / `Executor::validate`.
///
/// Returns `None` when no identity flag was given, so `apcore` constructs its
/// own default context exactly as it does today -- the pre-FE-14 behaviour.
#[must_use]
pub fn identity_context() -> Option<Context<Value>> {
    let identity = cli_identity()?;
    Some(Context::<Value>::new(identity.to_identity()))
}

/// The `Context` a **delegated-execution gate** must present (spec section
/// 4.10).
///
/// Never `None`. PROTOCOL_SPEC section 6.5 makes every conditional rule a
/// non-match when a call supplies no context, while apcore's pipeline creates
/// one at Step 1 for *every* real call. A gate passing `None` would therefore
/// leave conditional `deny` rules inert on the delegated path while they fire
/// in-process -- the same silent bypass section 4.10 exists to close, one
/// level down.
///
/// With no identity flag the fallback reproduces exactly what
/// `Executor::call` builds for `ctx: None`: the `@external` caller with
/// identity type `external`, so an `identity_types` rule behaves identically
/// on both paths.
#[must_use]
pub fn delegated_gate_context() -> Context<Value> {
    match cli_identity() {
        Some(identity) => Context::<Value>::new(identity.to_identity()),
        None => Context::<Value>::new(Identity::new(
            DEFAULT_CALLER.to_string(),
            "external".to_string(),
            Vec::new(),
            std::collections::HashMap::new(),
        )),
    }
}

/// Help text for `--identity-id`. Normative across all three SDKs (spec
/// section 4.3): the `apcli-visibility` conformance fixtures byte-match root
/// `--help`, and spec section 7 rule 1 requires the
/// "Unauthenticated assertion, not authentication." clause.
pub const IDENTITY_ID_HELP: &str =
    "Assert Identity.id for ACL conditions. Unauthenticated assertion, not authentication.";

/// Help text for `--identity-type`. Normative -- see [`IDENTITY_ID_HELP`].
pub const IDENTITY_TYPE_HELP: &str = "Assert Identity.type for ACL conditions (default: user). \
     Unauthenticated assertion, not authentication.";

/// Help text for `--role`. Normative -- see [`IDENTITY_ID_HELP`].
pub const ROLE_HELP: &str = "Assert an Identity role for ACL conditions. Repeatable. \
     Unauthenticated assertion, not authentication.";

/// The three identity flags, built once so the root and `apcli acl check`
/// copies cannot drift in wording or metavar.
///
/// `global` is `true` at the root (so `apcli exec`, `apcli validate` and
/// business-module dispatch see them) and `false` on `acl check`, which
/// declares its own copies per spec section 4.5.
pub(super) fn identity_args(global: bool) -> [Arg; 3] {
    [
        Arg::new("identity-id")
            .long("identity-id")
            .global(global)
            .value_name("ID")
            .help(IDENTITY_ID_HELP),
        Arg::new("identity-type")
            .long("identity-type")
            .global(global)
            .value_name("TYPE")
            .help(IDENTITY_TYPE_HELP),
        Arg::new("role")
            .long("role")
            .global(global)
            .action(ArgAction::Append)
            .value_name("ROLE")
            .help(ROLE_HELP),
    ]
}

/// Attach `--identity-id`, `--identity-type` and `--role` as global root
/// flags.
///
/// They are global so that `apcli exec`, `apcli validate` and business-module
/// dispatch see the same values. `apcli acl check` additionally declares its
/// own non-global copies (spec section 4.5); clap resolves the two levels
/// **per argument**, so a subcommand-level flag overrides only its own
/// counterpart and a root flag not restated at the subcommand level still
/// applies.
pub fn apply_identity_flags(cmd: Command) -> Command {
    cmd.args(identity_args(/*global*/ true))
}

/// Read the three identity flags out of parsed matches.
#[must_use]
pub fn identity_from_matches(matches: &clap::ArgMatches) -> CliIdentity {
    CliIdentity {
        id: matches.get_one::<String>("identity-id").cloned(),
        identity_type: matches.get_one::<String>("identity-type").cloned(),
        roles: matches
            .get_many::<String>("role")
            .map(|vals| vals.cloned().collect())
            .unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// Strategy bypass warning (section 6.2)
// ---------------------------------------------------------------------------

/// Warn on stderr when a strategy that omits `acl_check` is selected while an
/// ACL is attached.
///
/// The wording says *configured* on purpose: bypassing a real rule set is not
/// the same event as running with no rules at all. The spec renders the banner
/// with a warning sign glyph; this crate is ASCII-only (`make check-chars`), so
/// the marker is spelled `Warning:`.
pub fn warn_if_strategy_bypasses_acl(strategy: Option<&str>, acl_attached: bool) {
    if !acl_attached {
        return;
    }
    if let Some(name) = strategy {
        if ACL_BYPASSING_STRATEGIES.contains(&name) {
            eprintln!("Warning: Using '{name}' strategy - the configured ACL is not enforced.");
        }
    }
}
