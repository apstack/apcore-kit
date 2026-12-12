use std::process::ExitCode;

/// Exit codes follow the convention clap already applies to the usage errors it
/// catches, so that one class of mistake carries one code whoever noticed it:
///
/// * `0` — clean shutdown
/// * `1` — configuration or runtime error: the command line was well-formed, the
///   environment it named was not. A supervisor may retry these.
/// * `2` — usage error: the command line itself is wrong. Retrying it unchanged
///   will always fail.
///
/// Returning `Result` from `main` would collapse 1 and 2, because Rust's runtime
/// exits 1 for any `Err` — which is how `apcore-a2a --bogus` came to exit 2
/// (clap) while `apcore-a2a` with no backend source exited 1 (this crate).
fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("apcore_kit::a2a::invocation=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
        .with_writer(std::io::stderr)
        .try_init();
    match apcore_kit::a2a::cli::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            if error
                .downcast_ref::<apcore_kit::a2a::cli::UsageError>()
                .is_some()
            {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
