//! Isolated driver for `config_env.json`: the namespace registry and process
//! environment are process-wide, so this fixture owns its test binary.

#[path = "config/common.rs"]
mod config_fixture_common;

#[path = "config/config_env.rs"]
mod config_env;
