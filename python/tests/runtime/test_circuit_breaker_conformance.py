"""Drive the circuit breaker cases in the Kit middleware hardening fixture."""

from datetime import datetime, timedelta, timezone
from typing import Any

import pytest

from apcore.context import Context
from apcore_kit.runtime import CircuitBreakerMiddleware, CircuitBreakerOpenError, CircuitBreakerState
from tests._kit_fixtures import load_fixture

FIXTURE = load_fixture("middleware_hardening.json")
CASES = {case["id"]: case for case in FIXTURE["test_cases"]}


class _CapturingEmitter:
    def __init__(self) -> None:
        self.event_types: list[str] = []

    def emit(self, event: Any) -> None:
        self.event_types.append(event.event_type)


class _FrozenClock:
    """Manually advanced clock so recovery-window timing is deterministic."""

    def __init__(self) -> None:
        self._now = datetime(2026, 1, 1, tzinfo=timezone.utc)

    def __call__(self) -> datetime:
        return self._now

    def advance_ms(self, milliseconds: float) -> None:
        self._now += timedelta(milliseconds=milliseconds)


def _context(caller_id: str, trace_id: str = "0" * 31 + "1") -> Context:
    """A Context carrying the caller_id the breaker keys its circuits by."""
    return Context(trace_id=trace_id, caller_id=caller_id)


def _breaker_and_context(
    case: dict[str, Any],
    *,
    clock: _FrozenClock,
    emitter: _CapturingEmitter,
    open_threshold: float = 0.5,
    window_size: int = 10,
) -> tuple[CircuitBreakerMiddleware, Context, str, str]:
    breaker = CircuitBreakerMiddleware(
        open_threshold=case["input"].get("open_threshold", open_threshold),
        window_size=case["input"].get("window_size", window_size),
        recovery_window_ms=case["input"].get("recovery_window_ms", 30_000),
        min_samples=1,
        emitter=emitter,
        clock=clock,
    )
    module_id: str = case["input"]["module_id"]
    caller_id: str = case["input"]["caller_id"]
    return breaker, _context(caller_id), module_id, caller_id


def _drive_to_open(
    breaker: CircuitBreakerMiddleware,
    module_id: str,
    ctx: Context,
    *,
    errors: int,
    successes: int = 0,
) -> None:
    for _ in range(successes):
        breaker.before(module_id, {}, ctx)
        breaker.after(module_id, {}, {}, ctx)
    for _ in range(errors):
        try:
            breaker.before(module_id, {}, ctx)
        except CircuitBreakerOpenError:
            pass  # already open — the outcome below is still recorded
        breaker.on_error(module_id, {}, RuntimeError("simulated failure"), ctx)


def test_circuit_breaker_opens_at_threshold() -> None:
    case = CASES["circuit_breaker_opens_at_threshold"]
    emitter = _CapturingEmitter()
    breaker, ctx, module_id, caller_id = _breaker_and_context(case, clock=_FrozenClock(), emitter=emitter)

    _drive_to_open(
        breaker,
        module_id,
        ctx,
        errors=case["input"]["errors_in_window"],
        successes=case["input"]["successes_in_window"],
    )

    state = breaker.get_state(module_id, caller_id)
    assert state.value == case["expected"]["circuit_state"], (
        f"[{case['id']}] with {case['input']['errors_in_window']}/"
        f"{case['input']['window_size']} errors above threshold "
        f"{case['input']['open_threshold']}, state must be {case['expected']['circuit_state']}, got {state.value}"
    )
    assert (
        case["expected"]["event_emitted"] in emitter.event_types
    ), f"[{case['id']}] expected {case['expected']['event_emitted']!r}, emitted {emitter.event_types}"


def test_circuit_breaker_short_circuits_open() -> None:
    case = CASES["circuit_breaker_short_circuits_open"]
    clock = _FrozenClock()
    breaker, ctx, module_id, caller_id = _breaker_and_context(case, clock=clock, emitter=_CapturingEmitter())

    _drive_to_open(breaker, module_id, ctx, errors=10)
    assert breaker.get_state(module_id, caller_id) is CircuitBreakerState.OPEN

    # Still inside the recovery window: the call must never reach the module.
    clock.advance_ms(case["input"]["ms_since_opened"])
    module_reached = False
    with pytest.raises(CircuitBreakerOpenError) as excinfo:
        breaker.before(module_id, {}, ctx)
        module_reached = True

    # The WIRE CODE, not the class name. This asserted
    # `type(...).__name__ == "CircuitBreakerOpenError"`, a Python/TypeScript
    # class apcore-rust cannot have — Rust models these as ErrorCode variants —
    # so the case was unsatisfiable there by construction (apcore#81).
    assert excinfo.value.code == case["expected"]["error_code"], (
        f"[{case['id']}] expected error_code {case['expected']['error_code']}, " f"got {excinfo.value.code}"
    )
    assert (
        module_reached is case["expected"]["module_reached"]
    ), f"[{case['id']}] the module must not be reached while the circuit is OPEN"


def test_circuit_breaker_half_open_probe() -> None:
    case = CASES["circuit_breaker_half_open_probe"]
    clock = _FrozenClock()
    breaker, ctx, module_id, caller_id = _breaker_and_context(case, clock=clock, emitter=_CapturingEmitter())

    _drive_to_open(breaker, module_id, ctx, errors=10)
    clock.advance_ms(case["input"]["ms_since_opened"])

    assert breaker.get_state(module_id, caller_id).value == case["expected"]["circuit_state"], (
        f"[{case['id']}] after {case['input']['ms_since_opened']}ms (recovery window "
        f"{case['input']['recovery_window_ms']}ms) the circuit must be "
        f"{case['expected']['circuit_state']}"
    )

    probe_allowed = True
    try:
        breaker.before(module_id, {}, ctx)
    except CircuitBreakerOpenError:
        probe_allowed = False
    assert (
        probe_allowed is case["expected"]["probe_call_allowed"]
    ), f"[{case['id']}] HALF_OPEN must admit the first probe"

    # max_concurrent_probes: COUNT the probes HALF_OPEN actually admits and
    # compare that observation to the fixture. Asserting the fixture's own value
    # against `1` is a tautology — it passes no matter how many probes the
    # breaker lets through (apcore-python#32 / aiperceivable/apcore#81).
    max_probes = case["expected"]["max_concurrent_probes"]
    admitted = 1 if probe_allowed else 0
    for _ in range(max_probes + 1 - admitted):  # one attempt past the allowance
        try:
            breaker.before(module_id, {}, ctx)
        except CircuitBreakerOpenError:
            break
        admitted += 1
    assert admitted == max_probes, (
        f"[{case['id']}] HALF_OPEN must admit exactly {max_probes} concurrent probe(s), "
        f"but {admitted} were admitted"
    )


def test_circuit_breaker_closes_on_success() -> None:
    case = CASES["circuit_breaker_closes_on_success"]
    clock = _FrozenClock()
    emitter = _CapturingEmitter()
    breaker, ctx, module_id, caller_id = _breaker_and_context(
        case, clock=clock, emitter=emitter, open_threshold=0.5, window_size=10
    )

    _drive_to_open(breaker, module_id, ctx, errors=10)
    clock.advance_ms(30_000)
    assert breaker.get_state(module_id, caller_id) is CircuitBreakerState.HALF_OPEN

    # Driver-input precondition (NOT an SDK expectation): this driver hardcodes
    # the successful-probe path, so a fixture that switched `probe_result` must
    # fail here rather than silently keep testing the old scenario.
    assert case["input"]["probe_result"] == "success", (
        f"[{case['id']}] this driver only models a successful probe; "
        f"fixture now declares probe_result={case['input']['probe_result']!r}"
    )
    breaker.before(module_id, {}, ctx)
    breaker.after(module_id, {}, {}, ctx)

    assert (
        breaker.get_state(module_id, caller_id).value == case["expected"]["circuit_state"]
    ), f"[{case['id']}] a successful probe must close the circuit"
    assert (
        case["expected"]["event_emitted"] in emitter.event_types
    ), f"[{case['id']}] expected {case['expected']['event_emitted']!r}, emitted {emitter.event_types}"
