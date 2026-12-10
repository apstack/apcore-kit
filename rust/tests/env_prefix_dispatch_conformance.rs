//! Isolated driver for `env_prefix_dispatch.json`: namespace registration and
//! the `APCORE` prefix reservation are process-wide, so each case runs in a
//! child process owned by this binary.

#[path = "config/common.rs"]
mod config_fixture_common;

#[path = "config/env_prefix_dispatch.rs"]
mod config_env_prefix_dispatch;
