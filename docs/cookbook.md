# Cookbook

Twenty-four runnable examples, indexed by what you are trying to build.

Each one lives in its own folder, `examples/<name>/`, with `main.rs`, a `README.md` that
explains it properly, and an `expected-output.txt` recording that `scripts/check-examples.py` diffs against. This
page is the map; the explanation lives next to the code it explains, so the two cannot drift
apart.

Twenty-two run **offline**: no network, no keys, no local models. Where a model is involved
its reply is scripted, exactly how the loop is unit-tested, and the graph examples drive
deterministic closures. Against a real endpoint you swap the provider for `OpenAiCompat` /
`AnthropicNative` / `GeminiNative` / `AzureOpenAi` and nothing else changes. The two that are
not offline say so in their own titles.

```sh
cargo run --example <name>
```

**Start here if you want the whole picture rather than one piece of it:**

```sh
cargo run --features "mcp,tracing" --example production_pipeline
```

[`production_pipeline`](../examples/production_pipeline/README.md) is the composition: an
on-call remediation workflow with MCP tools, a failover transport stack, a priced budget, a
human approval gate, a checkpoint that survives a process restart, OpenTelemetry spans and two
audit trails, all in one run. Everything below takes those apart one at a time.

## Pick by what you're building

### Getting a run to happen

| If you want to… | Example | Key API |
|---|---|---|
| Ask a question, get a text answer | [`hello_run`](../examples/hello_run/README.md) | `AgenticBuilder::text` + `TextAnswer` |
| Let a run use a tool and return a **typed** conclusion | [`minimal_loop`](../examples/minimal_loop/README.md) | `FinishSpec` + `TypedTool` + `Runner` |
| Hold a **multi-turn** conversation under a context budget | [`chat_history`](../examples/chat_history/README.md) | `TranscriptWindow` + `ContextStrategy` |
| Stream tokens and progress to a UI as the run proceeds | [`streaming_offline`](../examples/streaming_offline/README.md) | `Runner::run_streamed` + `RunnerEvent` |
| Turn free text into one typed row, or fail honestly | [`structured_extraction`](../examples/structured_extraction/README.md) | `Extractor` + bounded repair |
| Build a prompt whose trusted and untrusted parts cannot be confused | [`prompt_template`](../examples/prompt_template/README.md) | `PromptTemplate` + `Provenance` |

### Retrieval, and keeping realms apart

| If you want to… | Example | Key API |
|---|---|---|
| Answer from a document corpus **safely** | [`rag_run`](../examples/rag_run/README.md) | `Retriever` + `RetrievalTool` |
| Serve many realms from one index without leaking between them | [`multi_realm_rag`](../examples/multi_realm_rag/README.md) | `scoped_by_realm` + `RetrievalFilter` |

### Workflows

| If you want to… | Example | Key API |
|---|---|---|
| Iterate: draft → critique → revise until good | [`reflection_graph`](../examples/reflection_graph/README.md) | `graph::presets::reflection` |
| Coordinate specialists under a lead | [`supervisor`](../examples/supervisor/README.md) | `graph::presets::supervisor` |
| Gate an effectful step on a **human decision** | [`hitl_approval`](../examples/hitl_approval/README.md) | `interrupt_before` + `GraphSession::resume` |
| Get a workflow reviewed *before* it is allowed to run | [`workflow_review`](../examples/workflow_review/README.md) | `to_mermaid` / `to_dot` / `topology` |
| Keep a long batch alive when one step is flaky | [`resilient_workflow`](../examples/resilient_workflow/README.md) | `RetryNode` + `FallbackNode` + `SubgraphNode` |

### Surviving production

| If you want to… | Example | Key API |
|---|---|---|
| Survive a process restart mid-run, without refilling the budget | [`pause_and_resume`](../examples/pause_and_resume/README.md) | `SessionCheckpoint` + `resume` |
| Stop a run in flight and leave the trail saying a person stopped it | [`cancel_a_run`](../examples/cancel_a_run/README.md) | `AgenticBuilder::assemble` + `stop_now(Cancelled)` |
| Keep answering while a model region is down | [`resilient_provider`](../examples/resilient_provider/README.md) | retry → failover → spacing → cache |
| Refuse to overspend, even when a fallback changes the model | [`cost_governance`](../examples/cost_governance/README.md) | `Bounds` + `PricingTable` |
| Stop a realm whose every run stayed inside its own budget | [`spend_ledger`](../examples/spend_ledger/README.md) | `SpendLedger` across runs |
| Run inference on a remote or air-gapped worker | [`split_relay`](../examples/split_relay/README.md) | the sans-IO `AgenticSession` |
| Block a prompt regression in CI | [`eval_harness`](../examples/eval_harness/README.md) | `EvalCase` + `Gate` + `check_gates` |

### Security

| If you want to… | Example | Key API |
|---|---|---|
| Keep a vendor credential out of your logs, and stop three injections | [`secrets_and_scanning`](../examples/secrets_and_scanning/README.md) | `SecretString` + `scrub` + `MarkerScanner` + `Fence` |
| Use tools from an MCP server **without** handing it your allow-list | [`mcp_tools`](../examples/mcp_tools/README.md) | `McpToolset::admit` (per name) |
| Answer support questions from real MCP tools, refunding exactly once | [`mcp_chatbot`](../examples/mcp_chatbot/README.md) | MCP + `Idempotency::Once` |
| See **all of it composed**, as a real system would | [`production_pipeline`](../examples/production_pipeline/README.md) | most of the crate at once |

### Against a real model

These two are **not offline**, they exist to validate the framework against real model
behaviour rather than a scripted reply, and they name the models they need in their own
headers.

| If you want to… | Example |
|---|---|
| Check the wire shape and the loop against a live local model | [`live_validation`](../examples/live_validation/README.md) |
| Exercise native function-calling and the harder behaviours live | [`live_advanced`](../examples/live_advanced/README.md) |

## Why the explanations are not on this page

They used to be, for ten of the twenty-four, and each was a shorter paraphrase of what the
example's own header already said. Two homes for one explanation is how documentation drifts
from its code, the failure this crate spends most of its length arguing against, so the
prose moved next to the code and this page became the map.

What a per-example README cannot do is tell you which example to open, because it does not
know the others exist. That is this page's job, and it is the only job it has.
