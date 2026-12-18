//! Embed APCore Kit in a Rust host with the top-level `app` layer.
//!
//! Build with `--features app` and adapt `EchoModule` to the framework's own
//! capability registration.

#[cfg(feature = "app")]
mod host {
    use std::sync::Arc;

    use apcore::module::ModuleAnnotations;
    use apcore::{Context, Module, Registry};
    use apcore_kit::app::AppBuilder;
    use serde_json::{json, Value};

    struct HealthReport;

    #[async_trait::async_trait]
    impl Module for HealthReport {
        fn description(&self) -> &str {
            "Return a fixed health report."
        }

        fn input_schema(&self) -> Value {
            json!({ "type": "object", "properties": {} })
        }

        fn output_schema(&self) -> Value {
            json!({ "type": "object", "properties": { "status": { "type": "string" } } })
        }

        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations::default()
        }

        async fn execute(
            &self,
            _inputs: Value,
            _ctx: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            Ok(json!({ "status": "ok" }))
        }
    }

    pub async fn run() -> Result<(), apcore::errors::ModuleError> {
        let registry = Arc::new(Registry::new());
        registry.register("host.health", HealthReport)?;

        let app = AppBuilder::new()
            .with_registry(Arc::clone(&registry))
            .with_metrics(true)
            .with_usage(true)
            .build()?;

        println!("{:?}", app.metrics.is_some());
        Ok(())
    }
}

fn main() {
    #[cfg(feature = "app")]
    {
        let _ = host::run();
    }
}
