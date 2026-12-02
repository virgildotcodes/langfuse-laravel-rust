# langfuse-laravel-rust

Langfuse integration for [Laravel for Rust](https://crates.io/crates/laravel-rust) applications: LLM observability exported to Langfuse over OpenTelemetry, scores, and prompt management with caching. Only observations created through this crate's API are sent to Langfuse; the host application's own tracing and APM setup is left untouched.
