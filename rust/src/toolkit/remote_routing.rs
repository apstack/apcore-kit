//! Remote routing and safe fallback policy for toolkit dispatch.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchState {
    NotDispatched,
    PossiblyDispatched,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct RemoteCallError {
    pub kind: String,
    pub dispatch_state: DispatchState,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

impl RemoteCallError {
    #[must_use]
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            dispatch_state: DispatchState::Unknown,
            status: None,
            code: None,
            message: "remote call failed".to_string(),
        }
    }

    #[must_use]
    pub fn with_dispatch_state(mut self, state: DispatchState) -> Self {
        self.dispatch_state = state;
        self
    }

    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
}

impl fmt::Display for RemoteCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RemoteCallError {}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RemoteProvenance {
    pub target_requested: String,
    pub executed_on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RemoteRouteResult<T> {
    pub output: T,
    pub provenance: RemoteProvenance,
    pub remote_calls: usize,
    pub local_calls: usize,
    pub fallback_calls: usize,
}

#[derive(Debug)]
pub struct RemoteRouteError {
    pub cause: RemoteCallError,
    pub provenance: RemoteProvenance,
}

impl fmt::Display for RemoteRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.cause)
    }
}

impl std::error::Error for RemoteRouteError {}

/// Execute the target policy and return output plus provenance/call counts.
pub fn route_remote<T, L, R, F>(
    execution_target: &str,
    local: L,
    remote: R,
    fallback: F,
    endpoint_configured: bool,
    offline: bool,
    repeatability: &str,
    fallback_on_status_codes: &[u16],
) -> Result<RemoteRouteResult<T>, RemoteRouteError>
where
    L: FnOnce() -> T,
    R: FnOnce() -> Result<T, RemoteCallError>,
    F: FnOnce() -> T,
{
    let target = execution_target.to_ascii_lowercase();
    if target == "local" {
        return Ok(RemoteRouteResult {
            output: local(),
            provenance: RemoteProvenance {
                target_requested: "local".into(),
                executed_on: "local".into(),
                fallback_reason: None,
            },
            remote_calls: 0,
            local_calls: 1,
            fallback_calls: 0,
        });
    }
    if target != "remote" && target != "auto" {
        return Err(RemoteRouteError {
            cause: RemoteCallError::new("invalid_target"),
            provenance: RemoteProvenance {
                target_requested: target,
                executed_on: "remote".into(),
                fallback_reason: None,
            },
        });
    }

    if target == "auto" {
        if !endpoint_configured {
            return Ok(RemoteRouteResult {
                output: fallback(),
                provenance: RemoteProvenance {
                    target_requested: "auto".into(),
                    executed_on: "fallback".into(),
                    fallback_reason: Some("no_remote_endpoint".into()),
                },
                remote_calls: 0,
                local_calls: 0,
                fallback_calls: 1,
            });
        }
        if offline {
            return Ok(RemoteRouteResult {
                output: fallback(),
                provenance: RemoteProvenance {
                    target_requested: "auto".into(),
                    executed_on: "fallback".into(),
                    fallback_reason: Some("offline_mode".into()),
                },
                remote_calls: 0,
                local_calls: 0,
                fallback_calls: 1,
            });
        }
    }

    match remote() {
        Ok(output) => Ok(RemoteRouteResult {
            output,
            provenance: RemoteProvenance {
                target_requested: target,
                executed_on: "remote".into(),
                fallback_reason: None,
            },
            remote_calls: 1,
            local_calls: 0,
            fallback_calls: 0,
        }),
        Err(error) => {
            if target == "auto" {
                if let Some(reason) =
                    fallback_reason(&error, repeatability, fallback_on_status_codes)
                {
                    return Ok(RemoteRouteResult {
                        output: fallback(),
                        provenance: RemoteProvenance {
                            target_requested: "auto".into(),
                            executed_on: "fallback".into(),
                            fallback_reason: Some(reason.into()),
                        },
                        remote_calls: 1,
                        local_calls: 0,
                        fallback_calls: 1,
                    });
                }
            }
            Err(RemoteRouteError {
                cause: error,
                provenance: RemoteProvenance {
                    target_requested: target,
                    executed_on: "remote".into(),
                    fallback_reason: None,
                },
            })
        }
    }
}

fn fallback_reason(
    error: &RemoteCallError,
    repeatability: &str,
    fallback_on_status_codes: &[u16],
) -> Option<&'static str> {
    if error.dispatch_state == DispatchState::NotDispatched {
        return Some("transport_unreachable");
    }
    if error.kind == "timeout"
        && error.dispatch_state == DispatchState::Unknown
        && repeatability == "safe_to_repeat"
    {
        return Some("transport_timeout");
    }
    if error.kind == "http"
        && error.status == Some(503)
        && error.dispatch_state == DispatchState::PossiblyDispatched
        && repeatability == "shared_deduplication"
    {
        return Some("remote_unavailable");
    }
    if error
        .status
        .is_some_and(|status| fallback_on_status_codes.contains(&status))
        && matches!(
            error.dispatch_state,
            DispatchState::NotDispatched | DispatchState::Unknown
        )
        && repeatability == "safe_to_repeat"
    {
        return Some("remote_unavailable");
    }
    None
}
