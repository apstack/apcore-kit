//! Isolated driver for `allow_unknown_namespaces.json`: namespace registration
//! is process-wide and permanent, so this fixture owns its test binary.

#[path = "config/common.rs"]
mod config_fixture_common;

#[path = "config/allow_unknown_namespaces.rs"]
mod allow_unknown_namespaces;
