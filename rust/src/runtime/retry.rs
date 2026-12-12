//! Retry middleware and its per-module invocation counter.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apcore::context::Context;
use apcore::context_key::ContextKey;
use apcore::errors::ModuleError;
use apcore::middleware::{Middleware, OnErrorOutcome, RetrySignal};
use async_trait::async_trait;
use serde_json::Value;

/// Base context key for retry counts, scoped by module ID.
pub const RETRY_COUNT_BASE: ContextKey<i64> = ContextKey::new("_apcore.mw.retry.count");

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct RetryConfig {
    pub max_retries: usize,
    pub strategy: String,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub jitter: bool,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            strategy: "exponential".to_string(),
            base_delay_ms: 100,
            max_delay_ms: 5_000,
            jitter: true,
        }
    }
}

fn extract_execution_state(error: &ModuleError) -> Option<&str> {
    error
        .details
        .get("execution_state")
        .and_then(Value::as_str)
        .or_else(|| {
            error
                .details
                .get("recovery")
                .and_then(Value::as_object)
                .and_then(|r| r.get("execution_state"))
                .and_then(Value::as_str)
        })
}

/// Requests retry only after a retryable failure confirmed to be pre-dispatch.
#[derive(Debug)]
pub struct RetryMiddleware {
    config: RetryConfig,
    priority: u16,
}

impl RetryMiddleware {
    #[must_use]
    pub fn new(config: RetryConfig, priority: u16) -> Self {
        Self { config, priority }
    }

    fn calculate_delay(&self, count: i64) -> u64 {
        let mut delay_ms = if self.config.strategy == "fixed" {
            self.config.base_delay_ms
        } else {
            let mult = 1u64
                .checked_shl(u32::try_from(count).unwrap_or(u32::MAX))
                .unwrap_or(u64::MAX);
            self.config
                .base_delay_ms
                .saturating_mul(mult)
                .min(self.config.max_delay_ms)
        };
        if self.config.jitter && delay_ms > 0 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos();
            let multiplier = u128::from(500_000 + nanos % 1_000_000);
            delay_ms =
                u64::try_from(u128::from(delay_ms) * multiplier / 1_000_000).unwrap_or(u64::MAX);
        }
        delay_ms
    }
}

#[async_trait]
impl Middleware for RetryMiddleware {
    fn name(&self) -> &'static str {
        "retry"
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        RETRY_COUNT_BASE.scoped(module_id).delete(ctx);
        Ok(None)
    }

    async fn on_error(
        &self,
        _module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error_outcome(
        &self,
        module_id: &str,
        inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<OnErrorOutcome>, ModuleError> {
        if error.retryable != Some(true) || extract_execution_state(error) != Some("not_executed") {
            return Ok(None);
        }

        let key = RETRY_COUNT_BASE.scoped(module_id);
        let count = key.get(ctx).unwrap_or(0).max(0);
        let max_retries = i64::try_from(self.config.max_retries).unwrap_or(i64::MAX);
        if count >= max_retries {
            return Ok(None);
        }

        let delay_ms = self.calculate_delay(count);
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        key.set(ctx, count + 1);
        Ok(Some(OnErrorOutcome::Retry(RetrySignal::new(inputs))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apcore::errors::ErrorCode;
    use serde_json::json;

    fn before_dispatch(mut error: ModuleError) -> ModuleError {
        error
            .details
            .insert("execution_state".into(), json!("not_executed"));
        error
    }

    #[test]
    fn test_retry_config_default() {
        let config = RetryConfig::default();
        assert_eq!(config.max_retries, 3);
        assert_eq!(config.strategy, "exponential");
        assert_eq!(config.base_delay_ms, 100);
        assert_eq!(config.max_delay_ms, 5000);
        assert!(config.jitter);
    }

    #[test]
    fn test_retry_config_serde_defaults() {
        let config: RetryConfig = serde_json::from_str(r#"{"max_retries": 5}"#).unwrap();
        assert_eq!(config.max_retries, 5);
        assert_eq!(config.strategy, "exponential");
        assert_eq!(config.base_delay_ms, 100);
    }

    #[test]
    fn test_calculate_delay_fixed_no_jitter() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 200,
                max_delay_ms: 5000,
                jitter: false,
            },
            100,
        );
        assert_eq!(mw.calculate_delay(0), 200);
        assert_eq!(mw.calculate_delay(1), 200);
        assert_eq!(mw.calculate_delay(5), 200);
    }

    #[test]
    fn test_calculate_delay_exponential_no_jitter() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 5,
                strategy: "exponential".to_string(),
                base_delay_ms: 100,
                max_delay_ms: 5000,
                jitter: false,
            },
            100,
        );
        assert_eq!(mw.calculate_delay(0), 100);
        assert_eq!(mw.calculate_delay(1), 200);
        assert_eq!(mw.calculate_delay(2), 400);
        assert_eq!(mw.calculate_delay(3), 800);
    }

    #[test]
    fn test_calculate_delay_exponential_capped() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 10,
                strategy: "exponential".to_string(),
                base_delay_ms: 100,
                max_delay_ms: 500,
                jitter: false,
            },
            100,
        );
        assert_eq!(mw.calculate_delay(4), 500);
    }

    #[test]
    fn test_calculate_delay_with_jitter_in_range() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 1000,
                max_delay_ms: 5000,
                jitter: true,
            },
            100,
        );
        for _ in 0..20 {
            let delay = mw.calculate_delay(0);
            assert!(delay >= 500, "delay {delay} should be >= 500");
            assert!(delay < 1500, "delay {delay} should be < 1500");
        }
    }

    #[test]
    fn test_retry_middleware_name() {
        let mw = RetryMiddleware::new(RetryConfig::default(), 100);
        assert_eq!(mw.name(), "retry");
    }

    #[tokio::test]
    async fn test_before_returns_none() {
        let mw = RetryMiddleware::new(RetryConfig::default(), 100);
        let ctx = Context::<serde_json::Value>::anonymous();
        let result = mw.before("test.mod", json!({"a": 1}), &ctx).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_after_resets_retry_count() {
        let mw = RetryMiddleware::new(RetryConfig::default(), 100);
        let ctx = Context::<serde_json::Value>::anonymous();
        RETRY_COUNT_BASE.scoped("mod.a").set(&ctx, 2);
        mw.after("mod.a", json!({}), json!({}), &ctx).await.unwrap();
        assert_eq!(RETRY_COUNT_BASE.scoped("mod.a").get(&ctx).unwrap_or(0), 0);
        assert!(!RETRY_COUNT_BASE.scoped("mod.a").exists(&ctx));
    }

    /// The gate is `retryable != Some(true)`, so BOTH non-retryable shapes must
    /// be refused: a code the policy resolves to `Some(false)`, and a code it
    /// leaves `None` for the module author.
    ///
    /// Before apcore#36 every `ModuleError::new` carried `None`, so a test that
    /// used `MODULE_EXECUTE_ERROR` alone covered the whole space. It no longer
    /// does — `Some(false)` is now reachable and is the shape a governance
    /// refusal takes.
    #[tokio::test]
    async fn test_on_error_non_retryable_returns_none() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );
        let ctx = Context::<serde_json::Value>::anonymous();

        // Resolved to Some(false) from the code — a refusal, terminal by policy.
        let denied = before_dispatch(ModuleError::new(ErrorCode::ACLDenied, "denied"));
        assert_eq!(denied.retryable, Some(false), "precondition");
        let result = mw
            .on_error_outcome("mod.a", json!({}), &denied, &ctx)
            .await
            .unwrap();
        assert!(result.is_none(), "a Some(false) code must not be retried");

        // Left unset for the module author to supply.
        let unset = before_dispatch(ModuleError::new(ErrorCode::ModuleExecuteError, "fail"));
        assert_eq!(unset.retryable, None, "precondition");
        let result = mw
            .on_error_outcome("mod.a", json!({}), &unset, &ctx)
            .await
            .unwrap();
        assert!(result.is_none(), "an unset code must not be retried");

        assert_eq!(
            RETRY_COUNT_BASE.scoped("mod.a").get(&ctx).unwrap_or(0),
            0,
            "neither refusal may consume a retry budget"
        );
    }

    /// Code-derived retryability applies once admission confirms non-execution.
    #[tokio::test]
    async fn test_on_error_honors_code_default_for_confirmed_non_execution() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );
        let inputs = json!({"key": "val"});

        for code in [ErrorCode::ModuleTimeout, ErrorCode::GeneralInternalError] {
            let ctx = Context::<serde_json::Value>::anonymous();
            // The error code supplies the retryable flag.
            let err = before_dispatch(ModuleError::new(code, "boom"));
            assert_eq!(err.retryable, Some(true), "precondition for {code:?}");

            let result = mw
                .on_error_outcome("mod.a", inputs.clone(), &err, &ctx)
                .await
                .unwrap();
            assert!(
                matches!(result, Some(OnErrorOutcome::Retry(signal)) if signal.inputs == inputs)
            );

            assert_eq!(RETRY_COUNT_BASE.scoped("mod.a").get(&ctx).unwrap_or(0), 1);
        }
    }

    /// `with_retryable` must beat the code-derived default in BOTH directions.
    /// Every other override site in the suite uses `MODULE_EXECUTE_ERROR`, whose
    /// default is `None` — that exercises "set from unset", not "override".
    #[tokio::test]
    async fn test_with_retryable_overrides_a_resolved_default() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );

        // An explicit true overrides a false code default for confirmed non-execution.
        let ctx = Context::<serde_json::Value>::anonymous();
        let forced_on =
            before_dispatch(ModuleError::new(ErrorCode::ACLDenied, "denied").with_retryable(true));
        assert_eq!(forced_on.retryable, Some(true));
        let result = mw
            .on_error_outcome("mod.a", json!({}), &forced_on, &ctx)
            .await
            .unwrap();
        assert!(
            result.is_some(),
            "explicit true must beat a Some(false) code"
        );

        // An explicit false overrides a true code default.
        let ctx = Context::<serde_json::Value>::anonymous();
        let forced_off = before_dispatch(
            ModuleError::new(ErrorCode::ModuleTimeout, "slow").with_retryable(false),
        );
        assert_eq!(forced_off.retryable, Some(false));
        let result = mw
            .on_error_outcome("mod.a", json!({}), &forced_off, &ctx)
            .await
            .unwrap();
        assert!(
            result.is_none(),
            "explicit false must override a retryable code"
        );
    }

    #[tokio::test]
    async fn test_on_error_retryable_returns_inputs() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 3,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );
        let ctx = Context::<serde_json::Value>::anonymous();
        let err = before_dispatch(
            ModuleError::new(ErrorCode::ModuleExecuteError, "fail").with_retryable(true),
        );
        let inputs = json!({"key": "val"});
        let result = mw
            .on_error_outcome("mod.a", inputs.clone(), &err, &ctx)
            .await
            .unwrap();
        assert!(matches!(result, Some(OnErrorOutcome::Retry(signal)) if signal.inputs == inputs));
        assert_eq!(RETRY_COUNT_BASE.scoped("mod.a").get(&ctx).unwrap_or(0), 1);
    }

    #[tokio::test]
    async fn test_on_error_exceeds_max_retries() {
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 2,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );
        let ctx = Context::<serde_json::Value>::anonymous();
        RETRY_COUNT_BASE.scoped("mod.a").set(&ctx, 2);
        let err = before_dispatch(
            ModuleError::new(ErrorCode::ModuleExecuteError, "fail").with_retryable(true),
        );
        let result = mw
            .on_error_outcome("mod.a", json!({}), &err, &ctx)
            .await
            .unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_retry_count_isolated_per_context() {
        // [mw-retry-counter] Two contexts for the same module_id must track
        // retry counts independently (the counter lives in context.data, not a
        // shared instance map), matching Python/TS.
        let mw = RetryMiddleware::new(
            RetryConfig {
                max_retries: 5,
                strategy: "fixed".to_string(),
                base_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
            },
            100,
        );
        let ctx_a = Context::<serde_json::Value>::anonymous();
        let ctx_b = Context::<serde_json::Value>::anonymous();
        let err = before_dispatch(
            ModuleError::new(ErrorCode::ModuleExecuteError, "fail").with_retryable(true),
        );

        // Drive ctx_a twice, ctx_b once — same module_id.
        mw.on_error_outcome("mod.a", json!({}), &err, &ctx_a)
            .await
            .unwrap();
        mw.on_error_outcome("mod.a", json!({}), &err, &ctx_a)
            .await
            .unwrap();
        mw.on_error_outcome("mod.a", json!({}), &err, &ctx_b)
            .await
            .unwrap();

        assert_eq!(RETRY_COUNT_BASE.scoped("mod.a").get(&ctx_a).unwrap_or(0), 2);
        assert_eq!(RETRY_COUNT_BASE.scoped("mod.a").get(&ctx_b).unwrap_or(0), 1);
    }

    #[tokio::test]
    async fn test_retry_count_uses_canonical_context_key() {
        // The key must be exactly `_apcore.mw.retry.count.{module_id}` (parity).
        let ctx = Context::<serde_json::Value>::anonymous();
        RETRY_COUNT_BASE.scoped("mod.a").set(&ctx, 3);
        let data = ctx.data.read();
        assert_eq!(
            data.get("_apcore.mw.retry.count.mod.a")
                .and_then(serde_json::Value::as_i64),
            Some(3)
        );
    }
}
