// apcore-cli -- Pipeline strategy commands (FE-11).
// Provides describe-pipeline subcommand showing execution pipeline steps.

use apcore::{Executor, Registry, StrategyInfo};
use clap::{Arg, Command};
use serde_json::Value;
use std::io::IsTerminal;

// ---------------------------------------------------------------------------
// Strategy info — delegates to the canonical Core executor description
// ---------------------------------------------------------------------------

/// Return a `StrategyInfo` for the named strategy from the canonical `apcore`
/// executor. This ensures the CLI always reflects the exact governed 11-step
/// PEP the executor actually runs rather than a parallel hardcoded list.
///
/// Legacy preset names are accepted as aliases of the fixed `governed`
/// strategy; unknown names return `None`.
fn get_strategy_info(strategy: &str) -> Option<StrategyInfo> {
    match strategy {
        "governed" | "standard" | "internal" | "testing" | "performance" | "minimal" => {
            Some(Executor::new_default(Registry::new()).describe_pipeline())
        }
        _ => None,
    }
}

/// Build the JSON payload for `describe-pipeline`. Every Core PEP step is
/// non-removable under Governed Assembly Mode and carries no purity claim.
fn describe_pipeline_payload(info: &StrategyInfo) -> Value {
    let steps: Vec<Value> = info
        .step_names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            serde_json::json!({
                "index": index + 1,
                "name": name,
                "pure": false,
                "removable": false,
            })
        })
        .collect();
    serde_json::json!({
        "strategy": info.name,
        "step_count": info.step_count,
        "steps": steps,
    })
}

// ---------------------------------------------------------------------------
// Command builder
// ---------------------------------------------------------------------------

/// Build the `describe-pipeline` clap subcommand.
pub fn describe_pipeline_command() -> Command {
    Command::new("describe-pipeline")
        .about("Show the execution pipeline steps for a strategy")
        .arg(
            Arg::new("strategy")
                .long("strategy")
                .value_parser([
                    "governed",
                    "standard",
                    "internal",
                    "testing",
                    "performance",
                    "minimal",
                ])
                .default_value("standard")
                .value_name("STRATEGY")
                .help("Strategy to describe (default: standard)."),
        )
        .arg(
            Arg::new("format")
                .long("format")
                .value_parser(["table", "json"])
                .value_name("FORMAT")
                .help("Output format."),
        )
}

/// Register the describe-pipeline subcommand on the root command.
pub fn register_pipeline_command(cli: Command) -> Command {
    cli.subcommand(describe_pipeline_command())
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Dispatch the `describe-pipeline` subcommand.
pub fn dispatch_describe_pipeline(matches: &clap::ArgMatches) {
    let strategy = matches
        .get_one::<String>("strategy")
        .map(|s| s.as_str())
        .unwrap_or("standard");
    let format = matches.get_one::<String>("format").map(|s| s.as_str());
    let fmt = crate::cli::output::resolve_format(format);

    let info = match get_strategy_info(strategy) {
        Some(info) => info,
        None => {
            eprintln!("Error: Unknown strategy: {strategy}");
            crate::cli::exit::exit_with(2);
        }
    };

    if fmt == "json" || !std::io::stdout().is_terminal() {
        let payload = describe_pipeline_payload(&info);
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        println!("Pipeline: {} ({} steps)\n", info.name, info.step_count);
        println!("  #    Step                         Pure   Removable   Timeout");
        println!("  ---- ---------------------------- ------ ----------- --------");
        for (i, s) in info.step_names.iter().enumerate() {
            println!("  {:<4} {:<28} {:<6} {:<11} --", i + 1, s, "no", "no");
        }
    }

    crate::cli::exit::exit_with(0);
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_strategy_info_standard() {
        let info = get_strategy_info("standard").expect("standard strategy must exist");
        let canonical = Executor::new_default(Registry::new()).describe_pipeline();
        assert_eq!(info.step_count, 11);
        assert_eq!(info.step_names, canonical.step_names);
        assert_eq!(info.step_names[0], "context_creation");
        assert!(info
            .step_names
            .contains(&"pre_execute_authorization".to_string()));
        assert!(info.step_names.contains(&"dispatch_admission".to_string()));
        assert!(info.step_names.contains(&"audit_outcome".to_string()));
        assert!(!info.step_names.contains(&"acl_check".to_string()));
        assert_eq!(info.name, "governed");
    }

    #[test]
    fn test_describe_pipeline_payload_marks_every_step_non_removable() {
        let info = get_strategy_info("governed").expect("governed strategy must exist");
        let payload = describe_pipeline_payload(&info);
        assert_eq!(payload["step_count"], 11);
        let steps = payload["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 11);
        for step in steps {
            assert_eq!(step["removable"], false, "{step}");
            assert_eq!(step["pure"], false, "{step}");
        }
    }

    #[test]
    fn test_get_strategy_info_internal() {
        let info = get_strategy_info("internal").expect("internal strategy must exist");
        assert_eq!(info.step_count, 11);
        assert_eq!(info.name, "governed");
    }

    #[test]
    fn test_get_strategy_info_testing() {
        let info = get_strategy_info("testing").expect("testing strategy must exist");
        assert_eq!(info.step_count, 11);
        assert_eq!(info.name, "governed");
    }

    #[test]
    fn test_get_strategy_info_performance() {
        let info = get_strategy_info("performance").expect("performance strategy must exist");
        assert_eq!(info.step_count, 11);
        assert_eq!(info.name, "governed");
    }

    #[test]
    fn test_get_strategy_info_minimal() {
        let info = get_strategy_info("minimal").expect("minimal strategy must exist");
        assert_eq!(info.step_count, 11);
        assert!(info.step_names.contains(&"execute".to_string()));
        assert_eq!(info.name, "governed");
    }

    #[test]
    fn test_get_strategy_info_unknown_returns_none() {
        assert!(get_strategy_info("unknown").is_none());
        assert!(get_strategy_info("").is_none());
    }

    #[test]
    fn test_describe_pipeline_command_builder() {
        let cmd = describe_pipeline_command();
        assert_eq!(cmd.get_name(), "describe-pipeline");
        let opts: Vec<&str> = cmd.get_opts().filter_map(|a| a.get_long()).collect();
        assert!(opts.contains(&"strategy"));
        assert!(opts.contains(&"format"));
    }

    #[test]
    fn test_register_pipeline_command() {
        let root = Command::new("test");
        let root = register_pipeline_command(root);
        let subs: Vec<&str> = root.get_subcommands().map(|c| c.get_name()).collect();
        assert!(subs.contains(&"describe-pipeline"));
    }
}
