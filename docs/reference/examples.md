<!-- description: The 26 example programs in the repository, what each one shows and how to run it. -->
<!-- tags: polarstrike-agentic, Reference, Examples -->

# Examples

The repository has 26 programs. All but two run without a key and without a network, because a script stands in for the model. Each has a page that explains it and a file with the output you should see.

**Terminal**

```sh
git clone https://github.com/PolarStrike-OpenSource/polarstrike-agentic
cd polarstrike-agentic
cargo run --example hello_run
```

Choose by what you want to build, not by name. If nothing fits, [Decide if it fits](../get-started/use-cases.md#find-your-case) goes from the case to the parts it needs.

## Start here

| Example | What it shows | Main types |
| --- | --- | --- |
| [`hello_run`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/hello_run) | The shortest complete run | `AgenticBuilder::text` |
| [`minimal_loop`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/minimal_loop) | A tool, a typed conclusion and limits | `FinishSpec`, `TypedTool`, `Runner` |
| [`structured_extraction`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/structured_extraction) | One text into one struct | `Extractor` |
| [`prompt_template`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/prompt_template) | Prompts that fail early | `PromptTemplate` |

## Tools and safety

| Example | What it shows | Main types |
| --- | --- | --- |
| [`mcp_tools`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/mcp_tools) | A hostile MCP server, and what is refused. Needs `--features mcp`. | `McpToolset::admit` |
| [`mcp_chatbot`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/mcp_chatbot) | A support chat over MCP tools that refunds exactly once. Needs `--features mcp`. | `McpClient`, `Idempotency::Once` |
| [`secrets_and_scanning`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/secrets_and_scanning) | A key that cannot be printed, and what a scanner finds and misses | `SecretString`, `scrub`, `MarkerScanner` |
| [`hitl_approval`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/hitl_approval) | Approval in a workflow and inside a run | `interrupt_before`, `run_gated` |

## Documents and conversations

| Example | What it shows | Main types |
| --- | --- | --- |
| [`rag_run`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/rag_run) | Answers from documents, one of them poisoned | `Retriever`, `RetrievalTool` |
| [`multi_realm_rag`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/multi_realm_rag) | One index, two customers, and citations that can be checked | `scoped_by_realm` |
| [`chat_history`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/chat_history) | A conversation that is shortened on the way | `TranscriptWindow` |
| [`streaming_offline`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/streaming_offline) | Every event of a streamed run | `run_streamed`, `RunnerEvent` |

## Limits and failures

| Example | What it shows | Main types |
| --- | --- | --- |
| [`cost_governance`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/cost_governance) | A gateway that moves a run to a more expensive model | `Bounds`, `PricingTable` |
| [`spend_ledger`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/spend_ledger) | A monthly limit that stops the fourth run | `SpendLedger` |
| [`resilient_provider`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/resilient_provider) | A region that is down, retries and a cache | `RetryProvider`, `FallbackProvider`, `CachedProvider` |
| [`pause_and_resume`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/pause_and_resume) | A run that continues in another process | `SessionCheckpoint` |
| [`cancel_a_run`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/cancel_a_run) | A stop that leaves a reason | `assemble`, `stop_now` |
| [`split_relay`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/split_relay) | The model on another machine | `AgenticSession` |

## Workflows

| Example | What it shows | Main types |
| --- | --- | --- |
| [`reflection_graph`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/reflection_graph) | Draft and review until it is good | `presets::reflection` |
| [`supervisor`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/supervisor) | One step that hands out work | `presets::supervisor` |
| [`resilient_workflow`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/resilient_workflow) | Retry, fallback and a workflow inside another | `RetryNode`, `FallbackNode`, `SubgraphNode` |
| [`workflow_review`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/workflow_review) | A graph drawn for review before it runs | `to_mermaid`, `topology` |

## Quality and everything together

| Example | What it shows | Main types |
| --- | --- | --- |
| [`eval_harness`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/eval_harness) | A changed prompt that a gate blocks | `EvalCase`, `Gate` |
| [`production_pipeline`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/production_pipeline) | Most of the crate in one program. Needs `--features "mcp,tracing"`. | Most of them |

## Against a real model

| Example | What it shows | Main types |
| --- | --- | --- |
| [`live_validation`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/live_validation) | A run with a tool, streaming, memory and a workflow. Needs [Ollama](https://ollama.com), but no key. | `OpenAiCompat`, `VectorMemory`, `AgenticNode` |
| [`live_advanced`](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/tree/main/examples/live_advanced) | Native function calling, and an attack against a real model. Needs [Ollama](https://ollama.com), but no key. | `with_native_tools`, `MarkerScanner` |

## Next steps

* [Quickstart](../get-started/quickstart.md)
* [Go to production](../operate/production.md)
