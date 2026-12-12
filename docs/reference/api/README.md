<!-- description: Every public type and function, what it does and when to use it. -->
<!-- tags: polarstrike-agentic, API -->

# API reference

Every public type and function of the package, with its fields, its errors and an example where one helps. The text is the same as on [docs.rs](https://docs.rs/polarstrike-agentic), because both come from the comments in the source.

Most of it can be imported at once:

```rust,ignore
use polarstrike_agentic::prelude::*;
```

If you want to learn how something works, start with the guides. Come here when you know the name and want the details.

## Run a model

| Page | What it covers |
| --- | --- |
| [Build and ask](build-and-ask.md) | Assemble a run, ask a question and get the result |
| [Runner and outcomes](runner-and-outcomes.md) | Run a session to its end, and every way it can end |
| [Sessions](sessions.md) | Move a run forward yourself, store it and continue it later |
| [Limits and prices](limits-and-prices.md) | The limits of a run, what models cost and why a run stopped |
| [Spend ledger](spend-ledger.md) | One budget for many runs |

## Give it tools

| Page | What it covers |
| --- | --- |
| [Tools](tools.md) | The tool trait, the registry, and who a run acts for |
| [Typed tools and delegates](typed-tools-and-delegates.md) | A tool from a function, and a tool that is a run of its own |
| [MCP tools](mcp-tools.md) | Tools from an MCP server, allowed one by one |

## Prompts and conclusions

| Page | What it covers |
| --- | --- |
| [Protocol and conclusions](protocol-and-conclusions.md) | How a reply is read, and how you describe your own result |
| [Extractor](extractor.md) | Turn a text into a value of your own type |
| [Prompts and templates](prompts-and-templates.md) | Build a prompt from trusted and untrusted parts |
| [Messages and attachments](messages-and-attachments.md) | The messages of a conversation, with images and documents |
| [Fences and scanners](fences-and-scanners.md) | Mark untrusted text, find suspicious phrases and split long documents |
| [Context window](context-window.md) | Shorten a conversation that grows too long |
| [Secrets](secrets.md) | Keep keys out of logs and error messages |

## Models

| Page | What it covers |
| --- | --- |
| [Providers](providers.md) | What every provider does, what it receives and what it returns |
| [Provider types](provider-types.md) | OpenAI-style servers, Anthropic, Gemini and Azure OpenAI |
| [Known endpoints](known-endpoints.md) | Functions that fill in the address of a known service |
| [Retry, fallback, rate limit and cache](retry-fallback-and-cache.md) | Wrappers that make a provider more reliable or cheaper |

## Data

| Page | What it covers |
| --- | --- |
| [Embeddings](embeddings.md) | Turn text into vectors and compare them |
| [Memory](notes-and-recall.md) | Notes that a run leaves for later runs |
| [Retrieval](search-and-documents.md) | Let a model search in your documents |

## Workflows

| Page | What it covers |
| --- | --- |
| [Workflow graphs](workflow-graphs.md) | Build a workflow from steps and connections |
| [Workflow steps](workflow-steps.md) | The kinds of steps, and how a step handles failures |
| [Running a workflow](running-a-workflow.md) | Run a workflow, limit it, pause it and continue it |

## Records and quality

| Page | What it covers |
| --- | --- |
| [Records](records-and-usage.md) | What the record of a run contains, and where it is stored |
| [Evaluation](evaluations.md) | Test the quality of answers and stop a build that makes them worse |
| [Tracing](tracing-names.md) | Spans and their names for your monitoring |
