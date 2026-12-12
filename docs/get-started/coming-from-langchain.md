<!-- description: Find the counterpart of each LangChain and LangGraph concept, what behaves differently, and what is not here. -->
<!-- tags: polarstrike-agentic, Overview, Migration -->

# Coming from LangChain

Most ideas you know have a counterpart here. The names differ less than the defaults: limits, permissions and a record are part of every run, and you turn them down and not on.

## Find the counterpart

| In LangChain or LangGraph | Here | What is different |
| --- | --- | --- |
| A chat model | `Provider` | You pass the key as a value. Nothing is read from the environment. |
| A prompt template | `PromptTemplate`, `SystemPromptBuilder` | A missing or misspelled variable is an error. Text from outside is bound as untrusted. |
| A tool | `Tool` or `TypedTool`, in a `ToolRegistry` | A tool declares whether it changes something and which permissions it needs. |
| The tool-calling loop | `AgenticBuilder`, or `AgenticSession` with a `Runner` | The loop is a value you can test, store and move, not a call that runs to the end. |
| An output parser or structured output | `FinishSpec`, and `Extractor` for a single call | A reply that does not fit is repaired a limited number of times and is never returned as a result. |
| Conversation memory | The message list you keep, with `TranscriptWindow` | You store it. Nothing is added to a prompt behind your back. |
| Vector memory and retrievers | `VectorMemory`, `Retriever` with `RetrievalTool` | Results enter the prompt as untrusted content. |
| Callbacks and tracing | `Recorder`, and the `tracing` feature | A run stops when a step cannot be recorded. |
| `StateGraph`, edges, `interrupt` | `Graph`, `.edge` and `.conditional`, `.interrupt_before` | A loop has a limit on rounds, visits, time and cost. |
| A checkpointer | `SessionCheckpoint`, `GraphCheckpoint` | Plain serde data you store. A pause does not refill the budget. |
| A recursion limit | `Bounds` | Covers tokens, cost and time as well, and a stop has a reason. |

## Move a tool

You have a Python function with a description:

**Python**

```python
@tool
def order_status(order_id: str) -> dict:
    """Returns the status of an order."""
    return orders.find(order_id)
```

The same tool in Rust:

**Rust**

```rust,ignore
#[derive(Deserialize)]
struct OrderStatus {
    order_id: String,
}

let order_status = TypedTool::from_handler(
    "order_status",
    "order_status {\"order_id\": \"<id>\"} returns the status of an order",
    |input: OrderStatus, invocation| async move {
        // The realm comes from the caller of the run, never from the model.
        let realm = invocation.realm().unwrap_or("default").to_string();
        Orders
            .find(&realm, &input.order_id)
            .await
            .ok_or_else(|| ToolError::msg("there is no order with this number"))
    },
);
```

If it changes something, add `.effectful()` and `.requiring([...])`. [Control what a tool may do](../security/permissions-and-effects.md) explains both.

## What comes with every run

In LangChain and LangGraph you can build most of this yourself, with callbacks, middleware and care. Here it is part of the run, and leaving it out takes a line of code.

| | What you get without adding anything |
| --- | --- |
| Limits | Rounds, tool calls, time, steps, sizes and tokens. Cost follows as soon as you [declare prices](../running/spending.md). |
| Content from others | Marked as untrusted in the prompt, with markers it cannot close |
| Tools | Read-only until you allow more, and checked against the caller |
| Answers | Checked by your code, repaired a few times, never made up |
| A record | Written before the run goes on, with the model that answered |
| The loop | The same object in a unit test, in a service and [split between two machines](../running/split-execution.md) |

## What is about the same

Extraction into a typed value, prompt templates, reply caching, retries and rate limits, search by meaning, text splitting, a choice of providers, and workflows with branches, loops, parallel steps, nesting, approvals and saved state. The names in the table above are the place to start.

## What is not here

* **Ready integrations.** There are no loaders for PDF or HTML and no clients for vector databases. You connect your own through `Retriever` and `MemoryStore`.
* **A conversation store.** You keep the messages and pass them in. [Hold a conversation](../data/conversations.md) shows how.
* **Summaries of old messages written by a model.** Old content is shortened or dropped. A summary would turn untrusted text into text that looks like yours.
* **A splitter that follows the structure of a document.** `chunk_text_indexed` cuts at spaces.
* **A hosted service** for traces or evaluations. Records go to your database, and evaluations run in your build.
* **The speed of a Python notebook.** If you need a demo over a few documents by Friday, use LangChain.

## Next steps

* [Decide if it fits](use-cases.md)
* [Quickstart](quickstart.md)
* [How a run works](../concepts/how-a-run-works.md)
