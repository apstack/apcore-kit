//! Resilience state vocabulary for `apcore_kit::runtime`.
//!
//! In APCore Kit 0.3.0, `*Middleware` classes (`CircuitBreakerMiddleware`,
//! `RetryMiddleware`, `LoggingMiddleware`) and `builtin_middleware_factories`
//! are retired; use `CircuitBreakerGuard` (`AdmissionGuard`), `OuterRetryDriver`,
//! and `LoggingObserver` (`OutcomeObserver`) instead.
//!
//! The legacy builder and middleware are no longer reachable from this module:
//! only the shared error constructor and state enum that
//! [`CircuitBreakerGuard`](crate::runtime::CircuitBreakerGuard) still uses are
//! exported.
//!
//! A consumer that still tries to construct the retired breaker must fail to
//! compile rather than silently get an unguarded executor:
//!
//! ```compile_fail
//! use apcore_kit::runtime::CircuitBreakerBuilder;
//!
//! let _ = CircuitBreakerBuilder::default().build();
//! ```
//!
//! ```compile_fail
//! use apcore_kit::runtime::middleware::CircuitBreakerMiddleware;
//! ```

pub use crate::runtime::circuit_breaker::{CircuitBreakerState, circuit_breaker_open};
