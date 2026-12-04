# Architecture

## Where this framework comes from

It was extracted from a production autonomous SOC analyst, a system whose inputs are
routinely attacker-authored and whose conclusions must survive audits. That origin fixed
the priorities: **trust boundaries first, bounded execution second, auditability third,
convenience last.** Every abstraction below exists because the production system needed
it, not because a demo did.

## The pillars

1. **Sans-IO kernel.** The reasoning loop is a pure state machine ([`AgenticSession`]);
   the driver owns every network call. Consequences: the loop is unit-testable with
   scripted replies, runnable split across machines (the feed calls *are* a relay
   protocol), and checkpointable (state is data, not a call stack).
2. **Evidence is untrusted.** Content carries a `Provenance` tier; untrusted material is
   fenced before entering any prompt; deterministic marker scanning exists precisely
   because a defense must not depend on the model honoring instructions.
3. **Bounded by construction.** `Bounds` is not optional. Exhaustion is a typed
   `StopReason`; a fabricated conclusion is unrepresentable in the type system.
4. **Schema-validated outcomes.** A `FinishSpec` defines what a valid conclusion *is*.
   Anything else gets bounded repair, then an honest stop.
5. **Every step is a record.** Sessions emit `StepRecord`s; the runner persists them
   *as the run happens* (audit-first: a run that cannot write its trail does not
   continue), each stamped with what produced it, the model and provider that actually
   served the round, and the prompt version in force.
6. **Authority is carried, never assumed.** A run names the `Caller` it acts for, and the
   registry checks each tool's declared permissions against it. A capability the triggering
   principal does not hold is not reachable through the model.

## The state machine

```text
            ┌───────────────── CallModel ────────────────┐
            ▼                                            │
   ┌─────────────┐   feed_model_reply    ┌────────────────────────┐
   │   driver    │──────────────────────▶│        parsed?         │
   └─────────────┘                       ├────────────────────────┤
            ▲                            │ violation → repair     │──▶ CallModel (bounded)
            │  feed_tool_results         │ Invoke    → RunTools   │──▶ driver runs the batch
            │  (bounded, fenced)         │ Finish    → Finished   │──▶ typed outcome
            └────────────────────────────┤ budget    → nudge      │──▶ CallModel
                                         │ exhausted → Stopped    │──▶ honest stop
                                         └────────────────────────┘
```

The driver never interprets replies and the session never does IO. `Runner` is the
standard async driver; a custom driver (e.g. a stateless HTTP relay that feeds one reply
per request against a resumed checkpoint) gets identical semantics because the semantics
live in the session.

## Crate layout

| Module | Feature | Contents |
|---|---|---|
| `message` | kernel | `Message`, `Role`, the wire shape |
| `content` | kernel | `Provenance`, `Fence`, `MarkerScanner` (+ `COMMON_INJECTION_MARKERS`, `PROTOCOL_MIMICRY_MARKERS`), `truncate_chars`, `chunk_text`, `chunk_text_indexed` (+ `Chunk`, source offsets, so a retrieved passage can cite its document), `estimate_tokens` |
| `prompt` | kernel | `SystemPromptBuilder`, `GroundingBuilder`, trust-tiered composition |
| `template` | kernel | `PromptTemplate`, `TemplateValues`, `TemplateError`, parse-once named variables; every value binds with a `Provenance` and evidence-tier values render fenced |
| `protocol` | kernel | `Action`, `FinishSpec`, `TextAnswer`, `Protocol`, `JsonProtocol`, `ToolCall`, `extract_json` |
| `bounds` | kernel | `Bounds`, `Pricing`, `PricingTable`, `StopReason` |
| `secret` | kernel | `SecretString`, `scrub`, credential containment, both directions |
| `session` | kernel | `AgenticSession`, `SessionConfig`, `ModelReply`, `Turn`, `SessionError`, `SessionCheckpoint` |
| `step` | kernel | `StepRecord`, `StepKind`, `Attribution`, `Usage` |
| `context` | kernel | `ContextStrategy`, `EvidenceCompactor`, `TranscriptWindow`, `CompactionReport` |
| `provider` | `client` | `Provider` (+ `id`, trait-level `chat_streamed`), `ChatParams`, `ChatReply`, `ProviderError`; adapters `openai`, `anthropic`, `gemini`, `azure`; the `known` preset catalog; wrappers `fallback`, `retry`, `rate_limit`, `cache` |
| `embedding` | `client` | `Embedder`, `OpenAiCompatEmbeddings`, `cosine_similarity` |
| `tool` | `client` | `Tool`, `Safety`, `Idempotency`, `Caller`, `ToolContext`, `Invocation`, `ToolError`, `ToolRegistry`; `tool::typed::TypedTool` (+ `derived` under `schema`); `tool::delegate::DelegateTool` |
| `memory` | `client` | `MemoryStore`, `MemoryRecord`, `InMemoryMemory`, `VectorMemory`, `RecallTool` |
| `retriever` | `client` | `Retriever`, `Document`, `RetrievalFilter`, `RetrievalTool`, `MemoryRetriever`, RAG, fenced |
| `extract` | `client` | `Extractor`, one-shot structured extraction |
| `runner` | `client` | `Runner`, `RunContext`, `RunOutcome`, `RunnerEvent`, `RunError` |
| `agentic_runner` | `client` | `AgenticRunner`, `AgenticBuilder`, the assembled front door |
| `graph` | `client` | The workflow runtime: `Graph`, `GraphState`, `Node` kinds, `GraphSession`, `GraphRunner`, `GraphCheckpoint`, `NodeRecord`, `presets` |
| `record` | `client` | `Recorder`, `RecorderError`, `InMemoryRecorder`, `DiscardRecorder` |
| `eval` | `client` | `EvalCase`, `evaluate`, `evaluate_concurrent`, `Gate`, `check_gates` |

## Feature flags

| Feature | Default | Adds |
|---|---|---|
| *(none)* |, | The sans-IO kernel: serde + thiserror only. Embeds anywhere. |
| `client` | ✅ | The IO ring: async-trait, reqwest (rustls), tokio(time), futures-util |
| `schema` |, | schemars-derived input schemas (`TypedTool::derived`) |
| `tracing` |, | Structured runner events via the `tracing` facade |

## Dependency policy

The kernel depends on `serde`/`serde_json`/`thiserror`, nothing else, enforced by the
`cargo test --no-default-features` gate in `CONTRIBUTING.md`. Platform-shaped concerns enter exclusively through
traits and values supplied consumer-side: persistence through `Recorder`, knowledge through
`MemoryStore` / `Retriever`, identity and entitlement through `Caller`, and credentials as
ready values the adapters then contain in a `SecretString` (resolving them from a vault, a
file, or a broker stays yours). The crate never grows a dependency on any PolarStrike
component. It is publishable stand-alone.
