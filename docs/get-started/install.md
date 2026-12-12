<!-- description: Add polarstrike-agentic to a Rust project, choose its features and pick a TLS provider. -->
<!-- tags: polarstrike-agentic, Install -->

# Install

You need Rust 1.88 or newer. Check with `rustc --version`, and run `rustup update` if it is older.

## Add the crate

**Terminal**

```sh
cargo new my-run
cd my-run
cargo add polarstrike-agentic
cargo add tokio --features macros,rt-multi-thread
cargo add serde --features derive
cargo add serde_json
```

Your application brings the async runtime: the crate asks `tokio` only for its timers and locks. You need `serde` and `serde_json` as soon as you define a typed tool or a typed conclusion.

Your `Cargo.toml` now holds:

**Cargo.toml**

```toml
[dependencies]
polarstrike-agentic = "1.0"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

## Choose features

| Feature | On by default | What it adds |
| --- | --- | --- |
| `client` | Yes | Model providers, tools, the async runner, workflows, evaluation and the spend ledger |
| `tls-ring` | Yes | A TLS crypto provider for HTTPS, so calls work without further setup |
| `schema` | No | Tool input schemas derived from your types |
| `tracing` | No | Spans and events from the runner through the `tracing` crate |
| `mcp` | No | Tools served by Model Context Protocol servers |

Turn on the ones you need:

**Terminal**

```sh
cargo add polarstrike-agentic --features schema,tracing,mcp
```

With `default-features = false` and nothing else you get the reasoning core alone: no network, no async runtime and three dependencies. Use it to embed the loop somewhere that makes its own calls. [Feature flags](../reference/feature-flags.md) lists what each one brings.

## Use your own TLS provider

HTTPS goes through `rustls`, which needs a crypto provider. The default feature `tls-ring` supplies one. A deployment that must use a specific provider, such as a FIPS-validated one, turns it off and installs its own:

**Cargo.toml**

```toml
[dependencies]
polarstrike-agentic = { version = "1.0", default-features = false, features = ["client"] }
rustls = { version = "0.23", default-features = false, features = ["fips"] }
```

Install the provider once at startup, before you create a model provider:

**src/main.rs**

```rust,ignore
rustls::crypto::default_fips_provider()
    .install_default()
    .expect("installed once, before any other provider");
```

> [!NOTE]
> If neither is in place, the first call returns an error that names both fixes. It does not panic.

## Next steps

* [Quickstart](quickstart.md)
* [Connect a model](../models/providers.md)
