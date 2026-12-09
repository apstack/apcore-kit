# Framework embedding examples

Minimal hosts that compose the APCore Kit `app` layer instead of wiring the
individual host layers by hand. Each example is intentionally short; replace
the in-memory module with the framework's own capability registration.

- `python_host.py` — `create_app` with config, runtime, ops, and toolkit.
- `typescript_host.ts` — `createApp` with the same layers.
- `rust_host.rs` — `AppBuilder` with config, runtime, ops, and toolkit.

The `app` layer never pulls a caller surface (`mcp`, `a2a`, `cli`, `packs`).
Add one of those when the host needs to expose the composed registry.
