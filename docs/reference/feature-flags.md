<!-- description: The Cargo features of polarstrike-agentic, what each one adds, and the combinations that make sense. -->
<!-- tags: polarstrike-agentic, Reference, Install -->

# Feature flags

| Feature | Default | Adds | Brings in |
| --- | --- | --- | --- |
| `client` | Yes | Providers, tools, the runner, workflows, retrieval, memory, evaluation, ledger | `reqwest`, `rustls`, `tokio` (timers and locks), `async-trait`, `futures-util` |
| `tls-ring` | Yes | A TLS crypto provider, used when your application has not installed one | `ring` |
| `schema` | No | `TypedTool::derived`. Turns on `client`. | `schemars` 0.8 |
| `tracing` | No | Spans and events from the runner, tools and workflows | `tracing` |
| `mcp` | No | The `mcp` module. Turns on `client`. | Nothing more |

Features only ever add. Turning one on never removes an item or changes what another does.

## Common combinations

**Cargo.toml**

```toml
# Most applications
polarstrike-agentic = "1.0"

# Derived schemas, MCP tools and tracing
polarstrike-agentic = { version = "1.0", features = ["schema", "mcp", "tracing"] }

# Your own TLS provider
polarstrike-agentic = { version = "1.0", default-features = false, features = ["client"] }

# The reasoning core only: no network and no async runtime
polarstrike-agentic = { version = "1.0", default-features = false }
```

Use one of these lines, not all four.

## The core without features

With `default-features = false` the crate needs only `serde`, `serde_json` and `thiserror`. You keep sessions, the reply protocol, bounds, prompts, templates, fences, scanners, checkpoints and step records. Your code makes the model calls: see [Run inference somewhere else](../running/split-execution.md).

## Requirements

| | |
| --- | --- |
| Rust | 1.88 or newer, edition 2024 |
| Unsafe code | None. The crate forbids it. |
| Async runtime | `tokio`, with the `client` feature. Your application starts it. |
| License | MIT or Apache 2.0, your choice |

## Next steps

* [Install](../get-started/install.md)
* [API reference](api/README.md)
