"""Embed APCore Kit in a Python host with the top-level `app` layer."""

from __future__ import annotations

from apcore_kit.app import create_app


class HealthReport:
    description = "Return a fixed health report."
    input_schema = {"type": "object", "properties": {}}
    output_schema = {"type": "object", "properties": {"status": {"type": "string"}}}

    def execute(self, inputs: dict, context: object = None) -> dict:
        return {"status": "ok"}


def main() -> None:
    app = create_app(
        config_path=None,
        enable_config=True,
        enable_runtime=True,
        enable_ops=True,
        enable_toolkit=True,
        enable_metrics=True,
        enable_usage=True,
    )

    app.registry.register("host.health", HealthReport())

    # Run a capability through the composed Core Executor. Governance,
    # middleware, metrics, and usage are already wired by `create_app`.
    result = app.call("host.health", {})
    print(result)
    print(app.render_prometheus_metrics())

    app.close()


if __name__ == "__main__":
    main()
