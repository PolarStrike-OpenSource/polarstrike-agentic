# polarstrike-agentic

[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue)](#msrv-and-stability-policy)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green)](#license)
[![crates.io](https://img.shields.io/crates/v/polarstrike-agentic)](https://crates.io/crates/polarstrike-agentic)
[![docs.rs](https://img.shields.io/docsrs/polarstrike-agentic)](https://docs.rs/polarstrike-agentic)

A security-first agentic AI framework for Rust.

Most agentic frameworks are prompt-plumbing libraries: convenient, unbounded, and blind to
the fact that the content flowing through them may be adversarial. This one is built from
the opposite premise. It was extracted from a production autonomous SOC analyst, where
every piece of evidence is potentially attacker-authored and every conclusion must survive
an audit.

- **A sans-IO reasoning kernel**: a pure, resumable state machine you can unit-test, pause,
  serialize and split across machines.
- **Untrusted content stays data**: evidence is fenced before it reaches a prompt, and the
  fence cannot be closed by the content it wraps.
- **Tools are capability grants**: a closed allow-list, opt-in side effects, permissions
  carried from the caller, and exactly-once execution for effectful tools.
- **Hard budgets**: rounds, tools, time, bytes, tokens and cost are all bounded, and running
  out is an honest stop, never a fabricated answer.
- **An audit trail by default**: every step is a durable record of what ran, on which model,
  under which prompt version.

## Status

Version 1.0.1, published on [crates.io](https://crates.io/crates/polarstrike-agentic).
Versions and their changes are recorded in
[`CHANGELOG.md`](CHANGELOG.md), and the compatibility promises in
[`STABILITY.md`](STABILITY.md), each beside the test that enforces it.

The test suite runs offline, against scripted model replies and a real HTTP server on a
local socket, so it is deterministic and needs no API key. The adapters are also validated
against real models:

| Validated live against | Result |
|---|---|
| Tool-using loop (`granite4.1:3b`) | real wire → model → tool dispatch → validated conclusion, audit trail intact |
| SSE token streaming | genuine incremental deltas, real token counts |
| Embeddings + semantic recall (`nomic-embed-text`) | correct nearest-neighbour retrieval |
| Graph runtime driving a real reasoning node | ran to completion |
| Native function-calling (`qwen3:8b`) | model emitted real `tool_calls`, normalized into the kernel action shape |
| **Prompt injection from a tool result** | arrived **fenced as data**; the run **stopped honestly** (`repairs exhausted`) rather than producing a compromised conclusion |

Reproduce them with a local [Ollama](https://ollama.com) and no paid key:
`cargo run --example live_validation` and `cargo run --example live_advanced`.

Sustained load is covered by `tests/soak.rs`, part of the ordinary suite: per-iteration cost
stays flat across 20,000 runs, and chunking stays linear on a large document.
`cargo test --release --test soak -- --nocapture` prints the measured numbers.

## Install

```toml
[dependencies]
polarstrike-agentic = "1.0"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

The crate's own `tokio` dependency enables only `sync` and `time`, so your application
brings the runtime. Add `serde` and `serde_json` when you define a typed conclusion or a
typed tool.

### Feature flags

| Feature | Default | What it adds |
|---|---|---|
| `client` | yes | Provider adapters, the tool registry, the async runner, workflows, eval, the spend ledger |
| `tls-ring` | yes | A TLS crypto provider ([ring](https://crates.io/crates/ring)) for HTTPS |
| `schema` | no | `TypedTool::derived`: tool input schemas derived from your types |
| `tracing` | no | Structured spans and per-turn events from the runner |
| `mcp` | no | Model Context Protocol tools over Streamable HTTP |

`default-features = false` with no features is the sans-IO kernel alone: no network, no
async runtime, three dependencies.

### TLS and FIPS deployments

HTTPS goes through rustls, which needs a crypto provider. The default `tls-ring` feature
supplies one, so the crate works out of the box. A deployment that must use a specific
provider, such as a FIPS-validated one, turns it off and installs its own once at startup,
before building any provider:

```toml
polarstrike-agentic = { version = "1.0", default-features = false, features = ["client"] }
rustls = { version = "0.23", default-features = false, features = ["aws_lc_rs", "fips"] }
```

```rust,ignore
rustls::crypto::default_fips_provider()
    .install_default()
    .expect("installed once, before any other provider");
```

Without `tls-ring` and without an installed provider, the first call through an adapter
returns an error that says so. It never panics.

## Hello world

A complete program against a keyless local endpoint ([Ollama](https://ollama.com)); any
entry in the `known` preset catalog, or any adapter, slots into the same line. Every
`rust` block in this file that is a complete program is compiled by `cargo test`; this one
is marked `no_run` only because running it needs a live model endpoint.

```rust,no_run
use polarstrike_agentic::prelude::*;

#[tokio::main]
async fn main() {
    // Or known::openai(key), AnthropicNative::new(base, key), GeminiNative::new(key), …
    let provider = known::ollama();

    // Who this run acts for, and where its trail goes. Neither has a default.
    let caller = Caller::new("investigation-8f21")
        .with_realm("acme")
        .with_principal("user:dana")
        .with_permissions(["alerts:read"]);
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("llama3.2"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You are a concise, accurate analyst.")
    .ask("Why is the sky blue?")
    .await;

    if let Some(answer) = outcome.output() {
        println!("{answer}");
    }
    // The run says what actually served it, not what was configured.
    println!(
        "{:?} | {} tokens",
        outcome.attributions(),
        outcome.usage().total_tokens()
    );
}
```

No endpoint yet? The same shape runs offline, with the model reply scripted exactly the way
the loop is unit-tested:

```sh
cargo run --example hello_run
```

## Design pillars

1. **Sans-IO kernel.** The reasoning loop is a pure, resumable state machine
   (`AgenticSession`): it tells the driver *call the model / run these tools / finished /
   stopped*, and the driver owns every network call, including whether the tools in a
   batch run concurrently. That is the driver's decision because it holds the registry
   and therefore knows which tools perform effects. The loop runs identically in unit
   tests, on a server, or split across machines (the feed calls are the relay protocol).
2. **Evidence is untrusted.** Content carries a provenance tier (`Contract` / `Operator`
   / `Evidence`). Untrusted material is fenced before entering a prompt, and **the fence
   cannot be closed by the content it wraps**: a tool result carrying the session's own
   close marker has it neutralized and the attempt recorded. Deterministic marker scanning
   gives consumers a second defense that does not depend on the model, and a tool
   definition arriving from an MCP server is scanned before it can reach the system prompt.
   A tool that **panics** is evidence like any other failure, and the run survives it.
3. **Bounded by construction.** Model rounds, tool invocations, repair strikes, wall
   clock, step count, result bytes, **cumulative tokens and cumulative cost** are all
   budgeted, including what a delegated sub-agent spends. Each of those bounds a single
   run; a `SpendLedger` outlives it, so a thousand runs that each finish inside their
   ceiling cannot add up to a bill nobody set. Exhaustion is an honest `StopReason`; a
   fabricated conclusion is unrepresentable.
4. **Schema-validated outcomes.** A `FinishSpec` defines what a valid conclusion *is*;
   free text can never drive the loop.
5. **Every step is a record.** Sessions emit durable `StepRecord`s carrying the model that
   actually served the round and the prompt version it ran under, which makes an autonomous
   run reviewable, comparable and bisectable after the fact. Workflows emit `NodeRecord`s
   beside them, and a **nested** run (a subgraph, a delegated sub-agent) records into the
   run it belongs to. A row is identified by `(run_id, scope, seq)`, because a parent and
   its child both number their steps from 1.

## The four gates between a model and a side effect

A tool is a capability grant, and the registry treats it like one. Every gate below is
enforced in code, not left to a consumer's convention:

| Gate | What it means |
|---|---|
| **The allow-list is closed** | Only a registered name, or one explicitly declared in a `with_fallback` scope, dispatches. Model output can never name an action you did not grant. |
| **Effects are opted into** | `Safety::Effectful` tools are denied unless the registry declares `allow_effectful()`. |
| **Authority is carried** | Every dispatch takes a `Caller`. A tool declares `required_permissions()`; the registry refuses when the caller lacks them, so a tool never runs with more authority than whoever triggered the run. |
| **Repeats are governed** | An effectful tool defaults to `Idempotency::Once`: the registry refuses an exact repeat within a run rather than double-executing a side effect the model asked for twice. The ledger lives in the registry by default; attach an `IdempotencyStore` for a run that can resume in another process. |

Every refusal is a **value**, not a crash: it comes back as evidence the model can act on,
so a denied call is a recoverable turn rather than a dead run.

Two further containment rules: an API key lives in a `SecretString` that has no `Display`
and whose `Debug` is a fixed redaction marker, and every upstream error body is scrubbed of
credential-shaped material before it can reach a consumer's logs.

## What ships

- **Kernel** (no IO dependencies): `AgenticSession` state machine, `JsonProtocol` +
  `FinishSpec`, provenance fencing + `MarkerScanner`, provenance-typed `PromptTemplate`,
  `Bounds`/`Pricing`/`PricingTable` (per-model rates)/`StopReason`,
  `StepRecord`/`Attribution`/`Usage`, serializable `SessionCheckpoint` (pause/resume),
  `ContextStrategy` (`EvidenceCompactor`, `TranscriptWindow`), `SecretString` + `scrub`,
  `chunk_text`/`chunk_text_indexed` (source offsets for citation)/`estimate_tokens`.
- **`client` feature**: the `Provider` trait (trait-level streaming) with `OpenAiCompat`
  (retries, SSE deltas, native function-calling including parallel-call normalization,
  `/models`), `AnthropicNative` (Messages API), `GeminiNative` (generateContent) and
  `AzureOpenAi` (deployment routing), with native function-calling and SSE token streaming
  on all four; the `known` preset catalog for the OpenAI-compatible ecosystem (Mistral,
  Groq, DeepSeek, Together, Fireworks, xAI, Perplexity, OpenRouter, HF, Cohere, Moonshot,
  Qwen, Ollama, LM Studio, vLLM); composable wrappers (`FallbackProvider`,
  `RetryProvider`, `RateLimitedProvider`, `CachedProvider`); `Embedder` +
  `OpenAiCompatEmbeddings` + `VectorMemory` (semantic recall behind the fenced
  `RecallTool`); `Tool`/`ToolRegistry`/`Caller`/`ToolContext` (safety classes, carried
  authority, idempotency in memory or durable through an `IdempotencyStore`, default-deny
  effectful, timeouts, native specs); `TypedTool` (validated typed handlers);
  `DelegateTool` (child sessions as tools); the async `Runner` (incremental `Recorder`
  persistence, context strategy); the `graph` workflow runtime (Mermaid/DOT topology
  export); the `eval` module (Corpus/Case/Gate over the production loop); and the `ledger`
  module, whose `SpendLedger` is consulted before every model call, so a caller already
  over its limit never makes one.
- **`schema` feature**: `TypedTool::derived`, input schemas derived from your types.
- **`tracing` feature**: structured spans and per-turn events from the runner.
- **`mcp` feature**: tools served by Model Context Protocol servers, admitted through the
  same registry gates as local tools.

## Documentation

The complete documentation is in [`docs/`](docs/README.md). Good places to start:

| You want to | Read |
|---|---|
| Decide whether it fits | [Decide if it fits](docs/get-started/use-cases.md) |
| Run something in five minutes | [Quickstart](docs/get-started/quickstart.md) |
| Understand the loop | [How a run works](docs/concepts/how-a-run-works.md) |
| Review the defenses | [Security model](docs/security/security-model.md) |
| Find any guide | [Table of contents](docs/SUMMARY.md) |
| Look up a type or a function | [API reference](docs/reference/api/README.md), or [docs.rs](https://docs.rs/polarstrike-agentic) |

Every public type and function is explained in the source. The API reference, docs.rs and your
editor all show that same text.

## Examples

Twenty-six examples. Twenty-four need no API key and no network, and
`python3 scripts/check-examples.py` runs every one of them and compares its output with a
recorded expectation. The remaining two validate against a live local model and say so in
their own headers. Each example is a use case rather than an API tour, and each one asserts
what it shows:

| Run it | What it shows |
|---|---|
| `cargo run --example hello_run` | the smallest run, a text answer, no `FinishSpec` to write |
| `cargo run --example minimal_loop` | the full loop: typed conclusion, one typed tool, hard bounds |
| `cargo run --example prompt_template` | templating where a missing variable is an error and untrusted values fence themselves |
| `cargo run --example structured_extraction` | free text to a typed record, with the repair loop recovering a bad reply |
| `cargo run --example cost_governance` | a spend ceiling that holds when a gateway silently swaps the model |
| `cargo run --example resilient_provider` | retry + fallback + rate-limit + cache, and why cached tokens are never charged |
| `cargo run --example multi_realm_rag` | RAG where the realm filter comes from the run, never from the model |
| `cargo run --example secrets_and_scanning` | a credential that cannot be printed, and three injections: one the corpus catches, one it does not, and one with no phrase to match |
| `cargo run --example pause_and_resume` | a session serialized to JSON and resumed with its budgets intact |
| `cargo run --example cancel_a_run` | an operator stops a run mid-call, and the trail says a person did it |
| `cargo run --example hitl_approval` | a workflow that pauses for human approval before an effectful step |
| `cargo run --example workflow_review` | a graph exported to Mermaid and DOT for review before it runs |
| `cargo run --example resilient_workflow` | retry, fallback and subgraph nodes, with the retries visible in the audit trail |
| `cargo run --example reflection_graph` and `supervisor` | the two workflow shapes people rebuild constantly |
| `cargo run --example chat_history` | multi-turn chat where the transcript is yours and the window is explicit |
| `cargo run --example streaming_offline` | token streaming through the production runner |
| `cargo run --example rag_run` | retrieval with the documents kept on the untrusted side of the fence |
| `cargo run --example split_relay` | inference on a remote worker while authority stays central |
| `cargo run --example eval_harness` | regression tests for prompts: a case fails and the gate catches it |
| `cargo run --features "mcp,tracing" --example production_pipeline` | **everything at once**: MCP tools, failover transport, priced budget, human approval, checkpoint/resume across a restart, OTel spans, two audit trails |
| `cargo run --features mcp --example mcp_tools` | a **hostile** MCP server: what admission refuses, and why discovery is not authorization |
| `cargo run --features mcp --example mcp_chatbot` | a support desk answering from real MCP tools, refunding exactly once |

The two live examples, `live_validation` and `live_advanced`, need a local
[Ollama](https://ollama.com) (still no paid key) and produced the table in
[Status](#status).

[Examples](docs/reference/examples.md) lists them by the problem they solve, and
[Decide if it fits](docs/get-started/use-cases.md) says plainly when this crate is the wrong
choice.

## Verify the claims yourself

Every claim above is backed by a check you can run:

```bash
cargo test --all-features        # 950 tests, plus 57 doctests
python3 scripts/prove-guarantees.py
python3 scripts/prove-guarantees.py --check-anchors    # every bait still points at its line
python3 scripts/prove-guarantees.py --check-defences   # every documented defence has a bait
python3 scripts/prove-guarantees.py --check-filters    # every bait names a test that exists
python3 scripts/prove-guarantees.py --self-test        # the harness's own verdicts, checked
```

`scripts/prove-guarantees.py` does not check that the tests pass; **it checks that they fail
when they should.** For each security guarantee it edits the source to break that guarantee,
runs the tests that claim to protect it, and requires them to fail. It then restores the
source byte for byte and requires `git diff` to be empty, so it refuses to start on a dirty
tree. The original bytes are journalled before any edit, so an interrupted run is repaired
by the next one, which names the file it restored.

```text
141/141 guarantees proven enforced; working tree restored clean.
```

The full pass takes about half an hour on a warm build cache. The `--check-*` modes need no
build and finish in milliseconds; `--check-defences` reads the list of defences out of
[`docs/security/security-model.md`](docs/security/security-model.md) and fails if any defence is held down by
no bait. If you break a guarantee and the suite stays green, that is a defect worth
reporting, and there is an issue template for it.

[`CONTRIBUTING.md`](CONTRIBUTING.md) lists the full set of checks to run before a change
lands, including the three rustdoc builds (`--all-features`, default and
`--no-default-features` each resolve a different link graph).

## Testing and coverage

Line coverage has a floor (`cargo llvm-cov --all-features --fail-under-lines 97.7`) that
sits just under the measured figure, so coverage cannot drift down unnoticed. It is raised
when the real number rises and never lowered to make a run pass.

**Currently measured: 97.74% lines across 950 tests** (doctests are not instrumented).

The percentage is read together with `scripts/coverage-split.py`. `cargo llvm-cov` also
instruments the crate's own `#[cfg(test)]` modules, so a `panic!()` arm inside a test,
unreachable precisely because the test passes, counts like an untested library branch, and
adding defensive tests pushes the number down. The script separates those lines from the
library's and prints each uncovered library line with its source, which is the list worth
acting on. What remains there is defensive or provably unreachable code, kept because
removing it would replace a typed error with a panic.

The transports are tested over a **real HTTP server on a real socket** (`src/testing.rs`,
test-only), so the tests verify which header carried the key, that `Retry-After` was read
before the body was consumed, and what a mid-stream disconnect actually does.

This README is part of the tested surface: `src/lib.rs` attaches it to the crate's
documentation, so its complete programs compile as doctests, and every API path named in
any sample must exist in [`api/public-api.txt`](api/public-api.txt).

The supply chain is checked with `cargo deny` (advisories, licences, banned crates, source
allow-listing; policy in [`deny.toml`](deny.toml)) and `cargo audit`:

```bash
cargo test --all-features                    # unit + integration + doctests
cargo llvm-cov --all-features                # coverage report
cargo deny --all-features check              # supply chain
cargo clippy --all-targets --all-features -- -D warnings
```

## MSRV and stability policy

The minimum supported Rust version is **1.88** (edition 2024 needs 1.85; the crate uses
`let`-chains, stabilized in 1.88), declared in `Cargo.toml`'s `rust-version`. Raising the
MSRV is a **minor** version bump, never a patch.

[**`STABILITY.md`**](STABILITY.md) is the full policy: what will not break, what is
explicitly not covered, and, for each promise, the check that fails when it is violated.
Two are worth naming here:

- **`api/public-api.txt`** is the crate's entire public surface, committed. It is
  regenerated before a release and reviewed as a diff, so an API change cannot land without
  appearing as added and removed lines.
- **`tests/wire_compatibility.rs`** pins the *serialized* shapes. A field rename inside
  `SessionCheckpoint` or `StepRecord` leaves every Rust signature identical while breaking
  every consumer's stored data, so those tests pin the key sets and the enum wire tokens
  that land in consumers' databases, and load historical payloads to prove old checkpoints
  still resume.

The crate follows semantic versioning: breaking changes land only in a new major version,
always listed in [`CHANGELOG.md`](CHANGELOG.md) under **Changed** with migration notes.

## Security

Please report vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md), not in
a public issue. The [security model](docs/security/security-model.md) describes the threat
model and every defence the crate implements.

## Contributing

Contributions are welcome. [`CONTRIBUTING.md`](CONTRIBUTING.md) covers the ground rules and
the checks to run, and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) applies to every project
space.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in this work by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms
or conditions.
