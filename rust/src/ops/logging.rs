//! Structured log records, output sinks, and invocation logging for Kit.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::middleware::{CallTimer, Middleware};
use apcore::utils::redaction::{RedactionConfig as CoreRedactionConfig, RedactionConfigError};
use async_trait::async_trait;
use chrono::Utc;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};

pub use apcore::utils::redaction::NEVER_REDACT_FIELDS as PROTECTED_LOG_FIELDS;

pub const DEFAULT_SENSITIVE_KEYS: &[&str] = &[
    "_secret_*",
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "apiKey",
    "access_key",
    "private_key",
    "authorization",
    "auth",
    "credential",
    "cookie",
    "session",
    "bearer",
    "ssn",
    "credit_card",
];

/// Host-side redaction settings backed by Core's field and value matchers.
#[derive(Debug, Clone)]
pub struct RedactionConfig {
    rules: CoreRedactionConfig,
    pub enabled: bool,
}

impl Default for RedactionConfig {
    fn default() -> Self {
        Self::from(
            CoreRedactionConfig::builder()
                .sensitive_keys(DEFAULT_SENSITIVE_KEYS.iter().copied())
                .build(),
        )
    }
}

impl From<CoreRedactionConfig> for RedactionConfig {
    fn from(rules: CoreRedactionConfig) -> Self {
        Self {
            rules,
            enabled: true,
        }
    }
}

impl RedactionConfig {
    pub fn with_regex_patterns(mut self, patterns: &[&str]) -> Result<Self, RedactionConfigError> {
        self.rules = self.rules.with_regex_patterns(patterns.iter().copied())?;
        Ok(self)
    }

    #[must_use]
    pub fn redact_map(&self, fields: &Map<String, Value>) -> Map<String, Value> {
        self.redact_fields(fields.iter())
    }

    fn redact_fields<'a>(
        &self,
        fields: impl Iterator<Item = (&'a String, &'a Value)>,
    ) -> Map<String, Value> {
        fields
            .map(|(key, value)| {
                let value = if self.enabled {
                    self.redact_inner(value, Some(key), 1)
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect()
    }

    #[must_use]
    pub fn redact_value(&self, value: &Value) -> Value {
        if self.enabled {
            self.redact_inner(value, None, 0)
        } else {
            value.clone()
        }
    }

    fn redact_inner(&self, value: &Value, key: Option<&str>, depth: usize) -> Value {
        let protected = key.is_some_and(|key| PROTECTED_LOG_FIELDS.contains(&key));
        let replacement = || Value::String(self.rules.replacement().to_owned());
        if !protected && key.is_some_and(|name| self.rules.field_matches(name)) {
            return replacement();
        }
        match value {
            Value::Array(_) | Value::Object(_) if depth > 32 => replacement(),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.redact_inner(item, None, depth + 1))
                    .collect(),
            ),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| {
                        (key.clone(), self.redact_inner(value, Some(key), depth + 1))
                    })
                    .collect(),
            ),
            Value::String(value) if !protected && self.rules.value_matches(value) => replacement(),
            _ => value.clone(),
        }
    }
}

fn emit_to_tracing(level: &str, message: &str, fields: Option<&Map<String, Value>>) {
    match level {
        "trace" => tracing::trace!(message = %message, fields = ?fields),
        "debug" => tracing::debug!(message = %message, fields = ?fields),
        "warn" | "warning" => tracing::warn!(message = %message, fields = ?fields),
        "error" | "fatal" => tracing::error!(message = %message, fields = ?fields),
        _ => tracing::info!(message = %message, fields = ?fields),
    }
}

/// Log level numeric values matching Python reference.
fn level_value(level: &str) -> u32 {
    match level.to_lowercase().as_str() {
        "trace" => 0,
        "debug" => 10,
        "warn" | "warning" => 30,
        "error" => 40,
        "fatal" => 50,
        _ => 20, // info and unknown levels default to 20
    }
}

/// Output format for log records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Text,
}

/// Trait object for host-configured text or JSON output.
type LoggerWriter = Box<dyn Write + Send + Sync>;

/// Logger that injects execution context into log records.
#[derive(Clone)]
pub struct ContextLogger {
    pub name: String,
    pub level: String,
    pub format: LogFormat,
    pub trace_id: Option<String>,
    pub module_id: Option<String>,
    pub caller_id: Option<String>,
    /// Rules applied to `extra` before it is written. Defaults to
    /// [`RedactionConfig::default`], as apcore-python and apcore-typescript
    /// do for a logger used directly rather than through the middleware.
    redaction: RedactionConfig,
    /// Optional writer. Without one, emit through the host tracing subscriber. Writes are mutex-guarded so
    /// `ContextLogger` remains `Send + Sync` even with a mutable writer.
    writer: Option<Arc<Mutex<LoggerWriter>>>,
}

impl std::fmt::Debug for ContextLogger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextLogger")
            .field("name", &self.name)
            .field("level", &self.level)
            .field("format", &self.format)
            .field("trace_id", &self.trace_id)
            .field("module_id", &self.module_id)
            .field("caller_id", &self.caller_id)
            .field("redaction", &self.redaction)
            .field(
                "writer",
                &self.writer.as_ref().map_or("tracing", |_| "<custom>"),
            )
            .finish()
    }
}

impl ContextLogger {
    /// Create a new context logger with the given name.
    pub fn new(redaction: RedactionConfig) -> Self {
        let mut logger = Self::named("apcore_kit.ops");
        logger.redaction = redaction;
        logger
    }

    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level: "info".to_string(),
            format: LogFormat::Json,
            trace_id: None,
            module_id: None,
            caller_id: None,
            redaction: RedactionConfig::default(),
            writer: None,
        }
    }

    /// Create a logger with context derived from execution context.
    pub fn from_context(ctx: &Context<serde_json::Value>, name: impl Into<String>) -> Self {
        let module_id = ctx.call_chain.last().cloned();
        let caller_id = ctx.caller_id.clone();
        Self {
            name: name.into(),
            level: "info".to_string(),
            format: LogFormat::Json,
            trace_id: Some(ctx.trace_id.clone()),
            module_id,
            caller_id,
            redaction: RedactionConfig::default(),
            writer: None,
        }
    }

    /// Set the minimum log level.
    pub fn set_level(&mut self, level: impl Into<String>) {
        self.level = level.into();
    }

    /// Set the output format.
    pub fn set_format(&mut self, format: LogFormat) {
        self.format = format;
    }

    /// Replace the redaction rules applied to fields emitted by this logger.
    pub fn set_redaction_config(&mut self, config: impl Into<RedactionConfig>) {
        self.redaction = config.into();
    }

    /// Send formatted records to a writer instead of the host tracing subscriber.
    pub fn set_writer(&mut self, writer: LoggerWriter) {
        self.writer = Some(Arc::new(Mutex::new(writer)));
    }

    fn write_line(&self, line: &str) {
        if let Some(ref w) = self.writer {
            let mut guard = w.lock();
            let _ = writeln!(*guard, "{line}");
        }
    }

    /// Emit a log record if level meets threshold.
    ///
    /// `extra` keys go under a nested `extra` object (D-28), redacted with
    /// this logger's rules at every depth; `trace_id`, `caller_id`,
    /// `module_id` and `span_id` are never redacted.
    pub fn emit(
        &self,
        level_name: &str,
        message: &str,
        extra: Option<&HashMap<String, serde_json::Value>>,
    ) {
        let threshold = level_value(&self.level);
        let msg_level = level_value(level_name);
        if msg_level < threshold {
            return;
        }

        let out = if extra.is_some()
            || self.trace_id.is_some()
            || self.module_id.is_some()
            || self.caller_id.is_some()
        {
            let mut fields = self.redaction.redact_fields(extra.into_iter().flatten());
            self.add_correlation(None, &mut fields);
            Some(fields)
        } else {
            None
        };
        self.write_record(level_name, message, out);
    }

    fn write_record(&self, level_name: &str, message: &str, out: Option<Map<String, Value>>) {
        if self.writer.is_none() {
            emit_to_tracing(level_name, message, out.as_ref());
            return;
        }

        let field = |key| out.as_ref()?.get(key)?.as_str();
        let trace_id = field("trace_id").or(self.trace_id.as_deref());
        let module_id = field("module_id").or(self.module_id.as_deref());
        let caller_id = field("caller_id").or(self.caller_id.as_deref());
        match self.format {
            LogFormat::Json => {
                let mut record = serde_json::Map::new();
                record.insert(
                    "timestamp".to_string(),
                    serde_json::Value::String(Utc::now().to_rfc3339()),
                );
                // D-28: lowercase level name (matches Python+TS).
                record.insert(
                    "level".to_string(),
                    serde_json::Value::String(level_name.to_lowercase()),
                );
                record.insert(
                    "logger".to_string(),
                    serde_json::Value::String(self.name.clone()),
                );
                record.insert(
                    "message".to_string(),
                    serde_json::Value::String(message.to_string()),
                );
                if let Some(trace_id) = trace_id {
                    record.insert(
                        "trace_id".to_string(),
                        serde_json::Value::String(trace_id.to_string()),
                    );
                }
                if let Some(module_id) = module_id {
                    record.insert(
                        "module_id".to_string(),
                        serde_json::Value::String(module_id.to_string()),
                    );
                }
                if let Some(caller_id) = caller_id {
                    record.insert(
                        "caller_id".to_string(),
                        serde_json::Value::String(caller_id.to_string()),
                    );
                }
                // D-28: nest user-supplied extras under a single `extra` key
                // so they cannot collide with the canonical top-level fields.
                if let Some(fields) = out {
                    record.insert("extra".to_string(), Value::Object(fields));
                }
                let json_str =
                    serde_json::to_string(&serde_json::Value::Object(record)).unwrap_or_default();
                self.write_line(&json_str);
            }
            LogFormat::Text => {
                let ts = Utc::now().to_rfc3339();
                let ctx_str = match (trace_id, module_id) {
                    (Some(tid), Some(mid)) => format!(" [trace={tid} module={mid}]"),
                    (Some(tid), None) => format!(" [trace={tid}]"),
                    (None, Some(mid)) => format!(" [module={mid}]"),
                    (None, None) => String::new(),
                };
                self.write_line(&format!(
                    "{} {} {}{} {}",
                    ts,
                    level_name.to_uppercase(),
                    self.name,
                    ctx_str,
                    message
                ));
            }
        }
    }

    /// Log a trace message.
    pub fn trace(&self, message: &str) {
        self.emit("trace", message, None);
    }

    /// Log a debug message.
    pub fn debug(&self, message: &str) {
        self.emit("debug", message, None);
    }

    /// Compile fields with bound correlation metadata and the configured redaction rules.
    #[must_use]
    pub fn format_fields(
        &self,
        context: Option<&Context<Value>>,
        fields: &Map<String, Value>,
    ) -> Map<String, Value> {
        let mut merged = self.redaction.redact_map(fields);
        self.add_correlation(context, &mut merged);
        merged
    }

    fn add_correlation(&self, context: Option<&Context<Value>>, fields: &mut Map<String, Value>) {
        for (key, value) in [
            (
                "trace_id",
                context
                    .map(|ctx| ctx.trace_id.as_str())
                    .or(self.trace_id.as_deref()),
            ),
            (
                "module_id",
                context
                    .and_then(|ctx| ctx.call_chain.last().map(String::as_str))
                    .or(self.module_id.as_deref()),
            ),
            (
                "caller_id",
                context
                    .and_then(|ctx| ctx.caller_id.as_deref())
                    .or(self.caller_id.as_deref()),
            ),
        ] {
            if let Some(value) = value {
                fields
                    .entry(key)
                    .or_insert_with(|| Value::String(value.to_owned()));
            }
        }
    }

    /// Log an info message and return its redacted fields.
    #[must_use]
    pub fn info(
        &self,
        message: &str,
        context: Option<&Context<Value>>,
        fields: &Map<String, Value>,
    ) -> Map<String, Value> {
        let out = self.format_fields(context, fields);
        if level_value("info") >= level_value(&self.level) {
            self.write_record("info", message, Some(out.clone()));
        }
        out
    }

    /// Log a warning message.
    pub fn warn(&self, message: &str) {
        self.emit("warn", message, None);
    }

    /// Log a warning message (alias).
    pub fn warning(&self, message: &str) {
        self.emit("warn", message, None);
    }

    /// Log an error message.
    pub fn error(&self, message: &str) {
        self.emit("error", message, None);
    }

    /// Log a fatal message.
    pub fn fatal(&self, message: &str) {
        self.emit("fatal", message, None);
    }
}

impl Default for ContextLogger {
    fn default() -> Self {
        Self::new(RedactionConfig::default())
    }
}

/// Emits logs from executor capture and settled governed outcomes.
#[derive(Debug)]
pub struct ObsLoggingMiddleware {
    logger: ContextLogger,
    log_inputs: bool,
    log_outputs: bool,
    timer: CallTimer,
}

impl ObsLoggingMiddleware {
    #[must_use]
    pub fn new(logger: ContextLogger) -> Self {
        Self::with_options(logger, true, true)
    }

    #[must_use]
    pub fn with_options(logger: ContextLogger, log_inputs: bool, log_outputs: bool) -> Self {
        Self {
            logger,
            log_inputs,
            log_outputs,
            timer: CallTimer::default(),
        }
    }

    #[must_use]
    pub fn with_redaction_config(mut self, config: impl Into<RedactionConfig>) -> Self {
        self.logger.set_redaction_config(config);
        self
    }

    fn fields(module_id: &str, ctx: &Context<Value>) -> HashMap<String, Value> {
        let mut fields = HashMap::from([
            ("trace_id".to_owned(), json!(ctx.trace_id)),
            ("module_id".to_owned(), json!(module_id)),
        ]);
        if let Some(caller) = &ctx.caller_id {
            fields.insert("caller_id".to_owned(), json!(caller));
        }
        fields
    }

    fn duration_ms(&self, module_id: &str, ctx: &Context<Value>) -> f64 {
        let elapsed = self.timer.finish(module_id, ctx);
        ctx.execution_duration_ms()
            .unwrap_or_else(|| elapsed.map_or(0.0, |time| time.as_secs_f64() * 1000.0))
    }
}

#[async_trait]
impl Middleware for ObsLoggingMiddleware {
    fn name(&self) -> &'static str {
        "logging"
    }

    fn priority(&self) -> u16 {
        700
    }

    async fn before(
        &self,
        module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.timer.start(module_id, ctx);
        let mut fields = Self::fields(module_id, ctx);
        if let Some(inputs) = ctx.redacted_inputs.as_ref().filter(|_| self.log_inputs) {
            fields.insert("inputs".to_owned(), json!(inputs));
        }
        self.logger
            .emit("info", &format!("Starting {module_id}"), Some(&fields));
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let duration_ms = self.duration_ms(module_id, ctx);
        let mut fields = Self::fields(module_id, ctx);
        fields.insert("duration_ms".to_owned(), json!(duration_ms));
        if let Some(inputs) = ctx
            .redacted_inputs
            .as_ref()
            .filter(|_| self.log_inputs && ctx.execution_duration_ms().is_some())
        {
            fields.insert("inputs".to_owned(), json!(inputs));
        }
        if let Some(output) = ctx.redacted_output.as_ref().filter(|_| self.log_outputs) {
            fields.insert("output".to_owned(), json!(output));
        }
        self.logger.emit(
            "info",
            &format!("Completed {module_id} in {duration_ms:.2}ms"),
            Some(&fields),
        );
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let mut fields = Self::fields(module_id, ctx);
        fields.insert(
            "duration_ms".to_owned(),
            json!(self.duration_ms(module_id, ctx)),
        );
        fields.insert("error".to_owned(), json!(error.message));
        fields.insert("error_code".to_owned(), json!(error.wire_code()));
        if let Some(inputs) = ctx.redacted_inputs.as_ref().filter(|_| self.log_inputs) {
            fields.insert("inputs".to_owned(), json!(inputs));
        }
        self.logger
            .emit("error", &format!("Error in {module_id}"), Some(&fields));
        Ok(None)
    }
}
