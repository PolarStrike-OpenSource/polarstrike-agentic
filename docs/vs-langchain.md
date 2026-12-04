# vs LangChain / LangGraph

An honest comparison, including where these frameworks are **ahead of us today** and what
we are building to close it. LangChain optimizes for breadth of integrations and speed of
Python prototyping; LangGraph adds a stateful graph runtime for complex multi-step
workflows. This framework optimizes for systems whose inputs are hostile and whose
conclusions must survive audits, in Rust, with the compiler as a co-reviewer.

We will not tell you the absence of a feature is a virtue. Where they win, we say so, and we
point at the roadmap.

## Where this framework is genuinely ahead

These have no equivalent in LangChain/LangGraph. They are the reason the framework exists.

| Capability | LangChain / LangGraph | polarstrike-agentic |
|---|---|---|
| Untrusted-content provenance + automatic fencing | ✗ (no trust model) | ✅ `Provenance`, `Fence`, builders (structural) |
| Deterministic injection tripwires | ✗ | ✅ `MarkerScanner`, model-independent (ships a default corpus; extend it) |
| Budgets | opt-in callbacks | ✅ mandatory `Bounds`; typed `StopReason`; ceilings on the *bill* (cumulative tokens, cost accrued via `Pricing`/`PricingTable`, per-model rates keyed by the model each reply *reported*, with a required default so an unpriced model never bills at zero) as well as the *shape*; a fabricated outcome is unrepresentable |
| Single-run loop architecture | call-stack loops | ✅ sans-IO state machine, identical in a unit test, on a server, and split across machines |
| Split execution (central authority, remote inference) | ✗ | ✅ session-as-relay (production-proven: air-gapped GPU executor) |
| Schema-validated conclusions | output parsers (best-effort) | ✅ `FinishSpec` gate: invalid = bounded repair, never an outcome |
| Tools as capability grants | duck-typed decorators | ✅ four enforced gates: a closed allow-list, a visible effect opt-in, permissions checked against the run's `Caller`, and single-execution by default for effects |
| Credential containment | plain strings in config objects | ✅ `SecretString` (no `Display`, redacting `Debug`) + `scrub` over every captured error body |
| Audit trail | callbacks / hosted tracing | ✅ `StepRecord` + **audit-first** persistence (can't record ⇒ don't act), a required `Recorder`, and per-step attribution of the model that actually served the round |
| Eval | LangSmith (hosted) | ✅ in-crate: cases/judges/gates over the **production** loop; CI-fail gates |
| Checkpoint / resume | LangGraph checkpointers | ✅ `SessionCheckpoint`, plain serde, budget-preserving, state-aware resume |
| Type safety | Python | ✅ Rust: `forbid(unsafe_code)`, `deny(missing_docs)`, non-exhaustive evolvable enums, MSRV pinned |

## Where we are at parity

| Capability | Notes |
|---|---|
| Structured extraction | `Extractor`, typed, bounded repairs, input fenced untrusted by default (≈ `with_structured_output`) |
| Prompt templating | `PromptTemplate` (≈ LangChain `PromptTemplate`), parse-once named variables; a missing *or* unknown variable is an error naming every offender of that kind at once (missing is checked first, so a misspelled key is reported as the name the template *wanted*, and the typo itself surfaces once that name is supplied), never a literal `{brace}` in the prompt; every value binds with a `Provenance`, and evidence-tier values render fenced automatically. No partials / few-shot template library |
| Response caching | `CachedProvider` + `ResponseCache` trait (keyed on model+params+full transcript) |
| Rate limiting / retries | `RateLimitedProvider` (interval spacing) + generic `RetryProvider` (retryable statuses, backoff) |
| Semantic memory / embeddings | `Embedder` + `/embeddings` adapter + `VectorMemory` (cosine recall, tag-filtered via `recall_filtered`); real vector DBs plug in behind `MemoryStore` |
| Text chunking | `chunk_text` / `chunk_text_indexed` (overlap, word-aware, Unicode-safe; the indexed form carries each chunk's `[start, end)` source offsets so a retrieved passage can cite its document), in the kernel. One whitespace-aware splitter, not LangChain's recursive separator hierarchy (paragraph → sentence → word) |
| Context management | two `ContextStrategy` impls with stated preservation contracts: `EvidenceCompactor` (compacts *only* fenced evidence, contract, grounding, and assistant turns untouchable; inert on chat-shaped growth) and `TranscriptWindow` (drops whole messages from the middle of a chat transcript, first two pinned, newest kept verbatim, no message ever rewritten in place). A pass that cannot meet its budget says so (`CompactionReport::over_budget`). No LLM-summarization strategy, see the roadmap row below |
| Provider breadth | native wires (Anthropic, Gemini, Azure) + the `known` preset catalog over one hardened OpenAI-compatible transport (OpenAI, Mistral, Groq, DeepSeek, Together, Fireworks, xAI, Perplexity, OpenRouter, HF, Cohere, Moonshot, Qwen, Ollama, LM Studio, vLLM, …) |

## Workflow orchestration, shipped, with the guarantees LangGraph lacks

The `graph` module (see the [workflows chapter](workflows.md)) is a full graph runtime. Every
node runs under `GraphBounds` (super-steps, node visits, wall clock) and its own
`Node::timeout`, and an `AgenticNode` carries the full single-run trust model, budgets, and
step trail. A plain `FnNode` body is your code: the graph bounds and records *when* it ran,
not what it did inside. And the node trail is opt-in, `GraphRunner::new()` records nothing
until you attach a `GraphRecorder`, unlike a single run, which cannot be built without naming
its `Recorder`.

| Capability | LangGraph | polarstrike-agentic |
|---|---|---|
| Graph of nodes + edges over typed shared state | ✅ `StateGraph` | ✅ `Graph` / `GraphState` + reducers |
| Conditional branching + cycles | ✅ | ✅ conditional edges; cycles bounded by `GraphBounds` (honest `Stopped`, never an infinite loop) |
| Parallel fan-out / fan-in | ✅ | ✅ concurrent fan-out; **deterministic** reducer-based join |
| Subgraphs (composition) | ✅ | ✅ `SubgraphNode` |
| Human-in-the-loop | ✅ `interrupt()` | ✅ `interrupt_before` → a checkpoint you persist and resume (real approval gates) |
| Streaming intermediate state | ✅ | ✅ `run_streamed` emits a `GraphEvent` per transition |
| Checkpoint / resume | ✅ checkpointers | ✅ `GraphCheckpoint`, plain serde, budget-preserving |
| Per-step audit trail | callbacks | ✅ `NodeRecord`, persisted **audit-first** |
| Sans-IO / relayable executor | ✗ | ✅ `GraphSession`, drive it across machines or one node per request |
| A whole reasoning *run* as a node | ✅ | ✅ `AgenticNode`, a full fenced, bounded, audited session per visit, under a `Caller` you declare |
| Topology export for review / diagrams | ✅ `get_graph()` + Mermaid | ✅ `Graph::to_mermaid` / `to_dot` / `topology()`, review a workflow's shape without running it |

## Also shipped (was "roadmap" in this page's first draft)

| Capability | polarstrike-agentic |
|---|---|
| Run presets | `graph::presets::{reflection, supervisor}`; ReAct = an `AgenticNode`, plan-execute = a `supervisor` |
| Native tool-calling | OpenAI, Anthropic, Gemini, **and Azure** native (one spec source across all providers) |
| First-class RAG | `Retriever` + `RetrievalTool` (retrieved docs enter fenced) + `MemoryRetriever`; **filtered retrieval**, `retrieve_filtered(query, k, &RetrievalFilter)` is fail-closed (a backend that cannot enforce a filter refuses rather than silently returning the whole corpus), and `RetrievalTool::scoped_by_realm` pins the caller's realm as a required tag |
| Provider resilience | `RetryProvider` (capped exponential backoff with equal jitter; honors a server `Retry-After`, itself capped at 300 s), `FallbackProvider` (failure cooldown: a failed endpoint is de-prioritized to last for a window instead of re-paying its timeout first on every call. It is never dropped from the chain, so no circuit ever opens and a cooldown alone never fails a call) |
| SSE token streaming | OpenAI, Anthropic, Gemini, **and Azure** parse a genuinely incremental SSE wire in `chat_streamed`, and `Runner::run_streamed` republishes each chunk as `RunnerEvent::TokenDelta`. Everything else merely *satisfies* the trait: `Provider::chat_streamed`'s default fires the callback once with the finished reply, as do the wrappers (`retry`, `fallback`, `rate_limit`, `cache`, none of which override it) and all four adapters in native-tools mode, where tool-call deltas are fragmentary. Deltas stop at the run boundary: a graph driver sees `GraphEvent` transitions only, because `AgenticNode` drives its child with `Runner::run` and the `Node` trait carries no event sink |

## Where LangGraph / LangChain are still ahead

| Capability | Them | polarstrike-agentic |
|---|---|---|
| Integration & ecosystem breadth, hosted tooling (LangSmith), Python iteration speed | ✅ | ✗ by design, a small, auditable surface: interfaces + honest reference impls, not 500 integrations |
| Conversation-history stores (`RunnableWithMessageHistory`, checkpointer-backed threads) | ✅ | ✗, you carry the transcript yourself (`AgenticBuilder::run(turns)` accepts prior turns; `TranscriptWindow` bounds it), but there is no built-in per-conversation store keyed by a session id |
| LLM-summarization memory (`ConversationSummaryMemory`) | ✅ | ✗, not shipped. The honest reason is a design problem, not a virtue: a model-written summary of fenced evidence is unfenced prose, so a safe version has to preserve provenance through the summary |
| Document loaders + recursive separator-hierarchy splitting | ✅ (PDF/HTML/… loaders, `RecursiveCharacterTextSplitter`) | ✗, one whitespace-aware splitter (`chunk_text_indexed`); loading and parsing documents stays consumer-side |

## The philosophical differences (why the trade is the point)

**Bounded vs unbounded.** A LangChain executor loops until it decides to stop. Here *every*
session carries budgets, rounds and wall clock, and also tokens and money, and blowing one
is a first-class, typed, recorded outcome: the difference between an incident and a log line.

**No hidden prompt magic.** LangChain composes prompts through layers of templates and
implicit memory insertion. Here the transcript is explicit data you can print at any step;
trust-tiered composition is a *builder you call*, not middleware that mutates.

**The model is not trusted.** Model output is *parsed against a schema*; evidence is *fenced
against the model*; and a tool request is *checked against the permissions of whoever
triggered the run*, so a hijacked model cannot reach a capability its caller never had.

**Eval measures production.** The eval harness drives the same session/protocol/tools that
production runs. There is no "eval version" of the loop to drift.

## The one-line recommendation

- Need a document-QA prototype by Friday, in Python? Use LangChain.
- Need a complex multi-actor workflow with the graph model *and* trust boundaries, hard
  budgets, and an audit trail? That is the `graph` module, see the
  [workflows chapter](workflows.md).
- Building an autonomous system that acts on hostile input, in Rust, under audit
  obligations, where a fabricated conclusion or an unbounded loop is an incident? That is
  what this framework is for, and what the roadmap is making complete.
