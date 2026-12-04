# polarstrike-agentic, Documentation

A security-first agentic AI framework for Rust. This is the guide; the **canonical
per-function reference is the rustdoc**, the crate builds under `#![deny(missing_docs)]`,
so every public item carries documentation:

```sh
cargo doc --all-features --open
```

## Chapters

| Chapter | What it covers |
|---|---|
| [Use cases & case studies](use-cases.md) | **Start here if you are deciding whether to adopt it**, when to reach for this crate and when a Python framework is the better answer, ten use cases each mapped to a runnable example, and three engineering case studies from this codebase |
| [The mental model](mental-model.md) | **Start here if you know LangChain/LangGraph**, the nouns, the lifecycle (before → during → after), the trust boundary, and a Rosetta table |
| [Architecture](architecture.md) | Design pillars, the sans-IO decision, crate layout, feature flags |
| [Getting started](getting-started.md) | The minimal loop, end to end, offline |
| [Sessions](sessions.md) | The state machine: turns, feeds, bounds and spend ceilings, honest stops, checkpoints, human-in-the-loop |
| [Workflows](workflows.md) | The graph runtime: typed state, nodes, conditional edges, cycles, fan-out/fan-in, subgraphs, interrupts, streaming |
| [The protocol](protocol.md) | Actions, `FinishSpec` validation, repair, reasoning-model tolerance, native tool-calling normalization |
| [Tools](tools.md) | The four gates between a model and a side effect, the closed allow-list, the effect opt-in, carried authority, governed repeats, plus typed tools and delegation |
| [Providers](providers.md) | The transport abstraction: attribution, credential containment, native wires (Anthropic, Gemini, Azure), the known-endpoint preset catalog, embeddings, fallback chains, caching, streaming |
| [Records & eval](records-and-eval.md) | The audit trail (attribution, prompt version, accounting), audit-first recording, the eval harness and gates |
| [Memory & context](memory-and-context.md) | Long-term memory, transcript budget management, trust-tiered prompt builders |
| [Security model](security-model.md) | The threat model and every defense, in one place |
| [vs LangChain](vs-langchain.md) | The capability matrix and the philosophical differences |
| [Cookbook](cookbook.md) | Runnable recipes, one per common shape, pick by what you're building |

## The 60-second tour

The front door, a text-answering run with no trait to implement and no prompt to
assemble by hand:

```rust,ignore
use polarstrike_agentic::prelude::*;

let caller = Caller::new("ask-1");       // whose authority the run carries
let recorder = InMemoryRecorder::new();  // where its audit trail goes

let outcome = AgenticBuilder::text(
    &provider,
    ChatParams::new("gpt-4o-mini"),
    RunContext::new(&caller, &recorder), // required: neither half has a default
)
.instructions("You are a concise, accurate assistant.")
.tool(my_tool)                           // optional: allow-listed, typed, read-only by default
.ask("Why is the sky blue?")
.await;                                  // → RunOutcome::{Finished | Stopped | Failed}
```

When you need a **typed, validated** conclusion (an enum verdict, a bounded score), define a
`FinishSpec` and use `AgenticBuilder::new(&provider, params, spec, context)`. When you need to
drive the state machine yourself, split execution, human-in-the-loop, checkpoint relay, drop
to the `AgenticSession` + `Runner` API (see
[Getting started](getting-started.md#under-the-hood-drive-the-session-yourself)).

## Cookbook (every recipe below runs offline)

The composition first, everything working together, which is the shape a real deployment
has and the one no single-concern example can show:

```sh
cargo run --features "mcp,tracing" --example production_pipeline
```

An on-call remediation workflow: MCP tools, a failover transport stack, a priced budget, a
human approval gate before the one effectful step, a checkpoint that survives a process
restart, OpenTelemetry spans, and two audit trails. It ends by resuming the same checkpoint
with the approval withheld, to show the gate is what stopped it.

Then the pieces, one concern each:

```sh
cargo run --example hello_run         # the 5-line text run (no FinishSpec to write)
cargo run --example minimal_loop      # a tool + a typed conclusion, end to end
cargo run --example rag_run           # RAG, retrieved documents enter fenced as evidence
cargo run --example reflection_graph  # a maker/critic reflection loop (cycles + a conditional edge)
cargo run --example supervisor        # a supervisor routing to specialist worker nodes
cargo run --example hitl_approval     # a human-in-the-loop approval gate (checkpoint + resume)
cargo run --example split_relay       # sans-IO split/relay: inference anywhere, authority central
cargo run --example chat_history      # a multi-turn transcript bounded by `TranscriptWindow`
cargo run --example streaming_offline # token streaming: `Runner::run_streamed` + `RunnerEvent`
```

Tools from an MCP server need the `mcp` feature:

```sh
cargo run --features mcp --example mcp_tools    # a HOSTILE server: what admission refuses, and why
cargo run --features mcp --example mcp_chatbot  # a support desk answering from real MCP tools
```

Two further examples are deliberately **not** offline: they validate the framework against
real model behavior on a live local [Ollama](https://ollama.com), and they name the models
they need in their own headers:

```sh
cargo run --example live_validation   # needs `granite4.1:3b` + `nomic-embed-text` pulled
cargo run --example live_advanced     # needs `qwen3:8b` (tool-capable) + `granite4.1:3b`
```
