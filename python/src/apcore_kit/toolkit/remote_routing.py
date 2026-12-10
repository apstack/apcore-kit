"""Remote routing and safe fallback policy for toolkit dispatch.

The router is transport-agnostic: callers supply local, remote, and fallback
callables. It enforces the safety rule that a fallback may only run when the
remote attempt is proven not to have produced a side effect, or when the caller
declared the operation safe to repeat (or shared-deduplicated).
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Awaitable, Callable, Mapping

__all__ = [
    "RemoteCallError",
    "RemoteRouteResult",
    "RemoteRouteError",
    "route_remote",
]


class RemoteCallError(Exception):
    """A remote attempt failure with the dispatch facts the router needs."""

    def __init__(
        self,
        kind: str,
        *,
        dispatch_state: str = "unknown",
        status: int | None = None,
        code: str | None = None,
        message: str = "remote call failed",
    ) -> None:
        super().__init__(message)
        self.kind = kind
        self.dispatch_state = dispatch_state
        self.status = status
        self.code = code


class RemoteRouteError(Exception):
    """Raised when the remote error must be propagated instead of falling back."""

    def __init__(self, cause: RemoteCallError, provenance: "RemoteProvenance") -> None:
        super().__init__(str(cause))
        self.cause = cause
        self.provenance = provenance


@dataclass(frozen=True)
class RemoteProvenance:
    target_requested: str
    executed_on: str
    fallback_reason: str | None = None

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "target_requested": self.target_requested,
            "executed_on": self.executed_on,
        }
        if self.fallback_reason is not None:
            out["fallback_reason"] = self.fallback_reason
        return out


@dataclass(frozen=True)
class RemoteRouteResult:
    output: Any
    provenance: RemoteProvenance
    calls: Mapping[str, int] = field(
        default_factory=lambda: {"remote": 0, "local": 0, "fallback": 0}
    )


def _call(callable_: Callable[[], Any]) -> Any:
    value = callable_()
    if isinstance(value, Awaitable):  # pragma: no cover - async adapters
        raise TypeError("route_remote requires synchronous callables")
    return value


def route_remote(
    *,
    execution_target: str,
    local: Callable[[], Any],
    remote: Callable[[], Any],
    fallback: Callable[[], Any],
    endpoint_configured: bool = True,
    offline: bool = False,
    repeatability: str = "unknown",
    fallback_on_status_codes: tuple[int, ...] = (),
) -> RemoteRouteResult:
    """Execute the target policy and return output plus provenance/call counts."""
    target = execution_target.lower()
    if target == "local":
        return RemoteRouteResult(
            output=_call(local),
            provenance=RemoteProvenance("local", "local"),
            calls={"remote": 0, "local": 1, "fallback": 0},
        )
    if target not in {"remote", "auto"}:
        raise ValueError(f"execution_target must be local, remote, or auto, got {execution_target!r}")

    if target == "auto":
        if not endpoint_configured:
            return RemoteRouteResult(
                output=_call(fallback),
                provenance=RemoteProvenance("auto", "fallback", "no_remote_endpoint"),
                calls={"remote": 0, "local": 0, "fallback": 1},
            )
        if offline:
            return RemoteRouteResult(
                output=_call(fallback),
                provenance=RemoteProvenance("auto", "fallback", "offline_mode"),
                calls={"remote": 0, "local": 0, "fallback": 1},
            )

    try:
        output = _call(remote)
    except RemoteCallError as error:
        provenance = RemoteProvenance(target, "remote")
        if target == "auto":
            reason = _fallback_reason(
                error,
                repeatability=repeatability,
                fallback_on_status_codes=fallback_on_status_codes,
            )
            if reason is not None:
                return RemoteRouteResult(
                    output=_call(fallback),
                    provenance=RemoteProvenance("auto", "fallback", reason),
                    calls={"remote": 1, "local": 0, "fallback": 1},
                )
        raise RemoteRouteError(error, provenance) from error

    return RemoteRouteResult(
        output=output,
        provenance=RemoteProvenance(target, "remote"),
        calls={"remote": 1, "local": 0, "fallback": 0},
    )


def _fallback_reason(
    error: RemoteCallError,
    *,
    repeatability: str,
    fallback_on_status_codes: tuple[int, ...],
) -> str | None:
    if error.dispatch_state == "not_dispatched":
        return "transport_unreachable"
    if error.kind == "timeout" and error.dispatch_state == "unknown" and repeatability == "safe_to_repeat":
        return "transport_timeout"
    if (
        error.kind == "http"
        and error.status == 503
        and error.dispatch_state == "possibly_dispatched"
        and repeatability == "shared_deduplication"
    ):
        return "remote_unavailable"
    if (
        error.status is not None
        and error.status in fallback_on_status_codes
        and error.dispatch_state in {"not_dispatched", "unknown"}
        and repeatability == "safe_to_repeat"
    ):
        return "remote_unavailable"
    return None
