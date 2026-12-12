<!-- description: A tool from a function, and a tool that is a run of its own. -->
<!-- tags: polarstrike-agentic, API -->

# Typed tools and delegates

A tool from a function, and a tool that is a run of its own.

| Module | What it contains |
| --- | --- |
| `polarstrike_agentic::tool::typed` | Tools whose input is a type of your own. The input of the model is read into your type before your function runs. If it does not fit, the model gets an error that says what is wrong. |
| `polarstrike_agentic::tool::delegate` | A tool that hands a task to a second run with its own model, its own tools and its own limits. The first run sees only the summary of the second one. Do not give the second run a tool that leads back to the first, because nothing but the limits would end that. |

| Name | What it is for |
| --- | --- |
| [`TypedTool`](#typedtool) | A tool made from a function and a type for its input |
| [`DelegateTool`](#delegatetool) | A specialist that another run can call like a tool |
| [`SessionBuilder`](#sessionbuilder) | Creates the session of the specialist from the input that the lead wrote |
| [`OutcomeSummarizer`](#outcomesummarizer) | Turns the outcome of the specialist into the result that the lead reads |

## TypedTool

A tool made from a function and a type for its input.

The function receives the input and an [`Invocation`](tools.md#invocation). Read the customer and the permissions from the second one, because the first was written by the model.

```rust,ignore
use polarstrike_agentic::tool::ToolRegistry;
use polarstrike_agentic::tool::typed::TypedTool;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Refund {
    order_id: String,
    cents: u64,
}

let refund = TypedTool::new(
    "refund",
    "refund {\"order_id\": \"<id>\", \"cents\": <amount>} -> issues a refund",
    json!({
        "type": "object",
        "properties": { "order_id": { "type": "string" }, "cents": { "type": "integer" } },
        "required": ["order_id", "cents"]
    }),
    |input: Refund, _invocation| async move {
        Ok(json!({ "order": input.order_id, "refunded_cents": input.cents }))
    },
)
// It moves money. The registry has to allow that, it happens at most once per run,
// and only for a caller with the permission.
.effectful()
.requiring(["refunds:write"]);

let registry = ToolRegistry::new().allow_effectful().register(refund);
```

### from_handler

```rust,ignore
pub fn from_handler<F, Fut>(
    name: impl Into<String>,
    catalog: impl Into<String>,
    handler: F,
) -> TypedTool<I>
where
    F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
```

Creates a tool without a JSON Schema. The model sees only the line in `catalog`.

This is enough for the default protocol. Function calling uses the schema, so create the tool with [`new`](#new) or `derived` for it.

### new

```rust,ignore
pub fn new<F, Fut>(
    name: impl Into<String>,
    catalog: impl Into<String>,
    parameters: Value,
    handler: F,
) -> TypedTool<I>
where
    F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
```

Creates a tool with a JSON Schema that you write yourself. Function calling shows it to the model.

### effectful

```rust,ignore
pub fn effectful(self) -> TypedTool<I>
```

Says that the tool changes something. It then needs a registry that allows effects, and the same call runs once per run.

### requiring

```rust,ignore
pub fn requiring<It, S>(self, permissions: It) -> TypedTool<I>
where
    It: IntoIterator<Item = S>,
    S: Into<String>,
```

Sets the permissions the caller needs.

### with_idempotency

```rust,ignore
pub fn with_idempotency(self, idempotency: Idempotency) -> TypedTool<I>
```

Changes whether the same call may run twice in a run.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> TypedTool<I>
```

Changes how long a call may take. The default is 30 seconds.

### derived

```rust,ignore
pub fn derived<F, Fut>(name: impl Into<String>, catalog: impl Into<String>, handler: F) -> TypedTool<I>
where
    F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
```

Creates a tool whose JSON Schema comes from the type of the input, so the two always match. Your type needs `#[derive(JsonSchema)]`.

Needs the feature `schema`.

## DelegateTool

A specialist that another run can call like a tool.

### new

```rust,ignore
pub fn new(
    name: impl Into<String>,
    catalog: impl Into<String>,
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    params: ChatParams,
    build: Arc<SessionBuilder<P>>,
    summarize: Arc<OutcomeSummarizer<P>>,
) -> DelegateTool<P>
```

Creates a specialist.

`catalog` tells the lead what it can do and which input it expects. `build` creates its session, and `summarize` turns its outcome into a result. The model, the tools and the parameters can differ from those of the lead.

If the specialist can change something, the tool counts as effectful too, and the registry of the lead has to allow that.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> DelegateTool<P>
```

Changes how long the whole task may take. The default is 300 seconds.

### with_context_strategy

```rust,ignore
pub fn with_context_strategy(
    self,
    strategy: std::sync::Arc<dyn crate::context::ContextStrategy>,
) -> DelegateTool<P>
```

Shortens the conversation of the specialist when it grows too long.

### with_recorder

```rust,ignore
pub fn with_recorder(self, recorder: Arc<dyn Recorder>) -> DelegateTool<P>
```

Stores the steps of the specialist as well. Without it, the record has only its summary.

You can use the recorder of the lead. The steps of the specialist carry its name in [`StepRecord::scope`](records-and-usage.md#steprecord).

## SessionBuilder

```rust,ignore
pub type SessionBuilder<P> = dyn Fn(&Value) -> AgenticSession<P> + Send + Sync
```

Creates the session of the specialist from the input that the lead wrote.

## OutcomeSummarizer

```rust,ignore
pub type OutcomeSummarizer<P> = dyn Fn(RunOutcome<<P as Protocol>::Output>) -> Value + Send + Sync
```

Turns the outcome of the specialist into the result that the lead reads. Include the case that it stopped or failed.

## Next steps

* [Add a tool](../../get-started/add-a-tool.md)
* [Delegate to a specialist](../../tools/delegation.md)
