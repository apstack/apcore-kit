//! Isolated driver for `config_project_root.json`: the cases change the
//! working directory and HOME/env between loads, so this fixture owns its own
//! test binary.

#[path = "config/common.rs"]
mod config_fixture_common;

#[path = "config/config_project_root.rs"]
mod config_project_root;
