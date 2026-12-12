<!-- description: Assemble a run, ask a question and get the result. -->
<!-- tags: polarstrike-agentic, API -->

# Build and ask

`polarstrike_agentic::agentic_runner`

The shortest way to run a model with tools: one builder that writes the system prompt, sets the limits and drives the run.

Start with [`AgenticBuilder`](#agenticbuilder). It is enough for almost every application. Use [`AgenticRunner`](#agenticrunner) when you wrote your own [`Protocol`](protocol-and-conclusions.md#protocol), and a [`Runner`](runner-and-outcomes.md#runner) with an [`AgenticSession`](sessions.md#agenticsession) when you want to hold the session yourself.

All of them run the same loop with the same guarantees. The builder only saves you the assembly.

| Name | What it is for |
| --- | --- |
| [`AgenticBuilder`](#agenticbuilder) | Assembles and runs a session: the system prompt, the tools, the limits and the loop |
| [`AgenticRunner`](#agenticrunner) | Runs a [`SessionConfig`](sessions.md#sessionconfig) that you assembled yourself |
| [`GatedBuilderRun`](#gatedbuilderrun) | How a run with a gate ended: with an outcome, or waiting for a decision |
| [`Assembly`](#assembly) | What [`AgenticBuilder::assemble`](#assemble) returns: the session and the parts of the runner |
| [`RunnerParts`](#runnerparts) | The tools, the model and the settings of a run |
| [`native_toolset`](#native_toolset) | Returns the tools and the conclusion in the form that function calling needs |

## AgenticBuilder

Assembles and runs a session: the system prompt, the tools, the limits and the loop.

The system prompt consists of your instructions, the rules for the reply and the list of your tools. For a text answer, start with [`AgenticBuilder::text`](#text). For your own type, start with [`AgenticBuilder::new`](#new).

```rust,ignore
let caller = Caller::new("ask-1");
let recorder = InMemoryRecorder::new();
// A run that answers with text. No type of your own and no prompt to assemble.
let outcome = AgenticBuilder::text(
    provider,
    ChatParams::new("gpt-4o-mini"),
    RunContext::new(&caller, &recorder),
)
.instructions("You are a concise, helpful assistant.")
.ask("Why is the sky blue?")
.await;
```

### text

```rust,ignore
pub fn text(provider: &'a dyn Provider, params: ChatParams, context: RunContext<'a>) -> AgenticBuilder<'a, TextAnswer>
```

Starts a run that answers with text.

### new

```rust,ignore
pub fn new(
    provider: &'a dyn Provider,
    params: ChatParams,
    spec: S,
    context: RunContext<'a>,
) -> AgenticBuilder<'a, S>
```

Starts a run that returns your own type. `spec` describes the fields and checks them.

### instructions

```rust,ignore
pub fn instructions(self, instructions: impl Into<String>) -> AgenticBuilder<'a, S>
```

Sets what the model should do. The text stands at the top of the system prompt.

The model trusts it, so never put text from a customer or a tool in here.

### tool

```rust,ignore
pub fn tool(self, tool: impl Tool + 'static) -> AgenticBuilder<'a, S>
```

Adds a tool. A tool that changes something also needs [`allow_effectful`](#allow_effectful).

A second tool with the same name replaces the first.

### typed_tool

```rust,ignore
pub fn typed_tool<I, F, Fut>(
    self,
    name: impl Into<String>,
    catalog: impl Into<String>,
    handler: F,
) -> AgenticBuilder<'a, S>
where
    I: DeserializeOwned + Send + 'static,
    F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
```

Adds a read-only tool from a function. The input is checked against your type before the function runs.

The model does not see the fields of the type, only the line you write in `catalog`. So name the fields there.

To change something, to require a permission, or to use native function calling, create a [`TypedTool`](typed-tools-and-delegates.md#typedtool) and pass it to [`tool`](#tool).

### registry

```rust,ignore
pub fn registry(self, registry: ToolRegistry) -> AgenticBuilder<'a, S>
```

Uses a registry that you built before. It replaces every tool added so far.

### with_fallback

```rust,ignore
pub fn with_fallback<I, N>(self, tool: impl Tool + 'static, names: I) -> AgenticBuilder<'a, S>
where
    I: IntoIterator<Item = N>,
    N: Into<String>,
```

Sends calls for the names you list to one tool.

Use it when a model keeps asking for `nmap` or `curl` although you only have one tool that runs commands. Other unknown names are still refused.

### with_idempotency_store

```rust,ignore
pub fn with_idempotency_store(
    self,
    store: std::sync::Arc<dyn crate::tool::IdempotencyStore>,
) -> AgenticBuilder<'a, S>
```

Stores which effects have already happened, so that a restart does not repeat them.

Without it, the list is in memory and is gone when the process ends. This crate has no store for a database. Implement [`IdempotencyStore`](tools.md#idempotencystore) over the one you have.

### allow_effectful

```rust,ignore
pub fn allow_effectful(self) -> AgenticBuilder<'a, S>
```

Allows tools that change something. Without it, they are refused.

### with_bounds

```rust,ignore
pub fn with_bounds(self, bounds: Bounds) -> AgenticBuilder<'a, S>
```

Sets the limits of the run.

### with_output_scanner

```rust,ignore
pub fn with_output_scanner(self, scanner: crate::content::MarkerScanner) -> AgenticBuilder<'a, S>
```

Looks for suspicious phrases in what the model writes. Off by default.

A hit becomes a note in the record and does not stop the run. If your application writes about attacks, choose your own phrases, because the common list would match its normal answers.

### with_evidence_scanner

```rust,ignore
pub fn with_evidence_scanner(self, scanner: crate::content::MarkerScanner) -> AgenticBuilder<'a, S>
```

Looks for suspicious phrases in what the tools return. Off by default.

This finds an attack that the model followed without repeating it. A scan of the output alone would miss that.

### with_tool_result_fence

```rust,ignore
pub fn with_tool_result_fence(self, fence: crate::content::Fence) -> AgenticBuilder<'a, S>
```

Changes the markers around tool results.

The default markers tell the model not to follow instructions inside them. Nothing else in the prompt says so. If you write your own, keep that sentence.

### with_budget_nudge

```rust,ignore
pub fn with_budget_nudge(self, nudge: impl Into<String>) -> AgenticBuilder<'a, S>
```

Changes the message that asks the model to conclude when it has used all its tool calls.

### with_prompt_version

```rust,ignore
pub fn with_prompt_version(self, version: impl Into<String>) -> AgenticBuilder<'a, S>
```

Writes the version of your prompt into every step of the record. With it you can compare results before and after a change.

### with_context_strategy

```rust,ignore
pub fn with_context_strategy(self, strategy: &'a dyn ContextStrategy) -> AgenticBuilder<'a, S>
```

Shortens the conversation before a model call when it grows too long.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: &'a dyn crate::ledger::SpendLedger) -> AgenticBuilder<'a, S>
```

Adds a limit that covers many runs, such as a budget per customer.

[`with_bounds`](#with_bounds) limits this run only. A thousand runs of 5.00 each cost 5,000, and each of them stayed within its limit. The ledger is asked before every model call, the first one included.

### without_batch_hint

```rust,ignore
pub fn without_batch_hint(self) -> AgenticBuilder<'a, S>
```

Does not tell the model that it can ask for several tools at once. Such replies are still accepted.

Small models are often more reliable without the hint.

### native_tools

```rust,ignore
pub fn native_tools(self) -> AgenticBuilder<'a, S>
```

Uses the function calling of the provider instead of JSON in text.

The default works with every chat model. Switch only if your model was trained for function calling. The provider has to receive the same tools from [`native_toolset`](#native_toolset). If it did not, the run is refused as [`RunError::Misconfigured`](runner-and-outcomes.md#runerror) before the first model call.

```rust,ignore
let registry = ToolRegistry::new(); // register your tools here
let spec = TextAnswer::new();
// The provider gets its list from the same registry and the same result type,
// so it cannot differ from what the run accepts.
let provider = OpenAiCompat::new("http://127.0.0.1:11434/v1", None)
    .with_native_tools(native_toolset(&registry, &spec));
let outcome = AgenticBuilder::new(
    &provider, ChatParams::new("qwen3:8b"), spec,
    RunContext::new(&caller, &recorder),
)
.instructions("Answer using the tools. Call `conclude` when done.")
.registry(registry)
.native_tools()          // suppress the JSON-in-text block; the API carries the tools
.ask("What is the population of Tokyo?")
.await;
```

### ask

```rust,ignore
pub async fn ask(self, question: impl Into<String>) -> RunOutcome<S::Output>
```

Runs one question to its outcome.

### run

```rust,ignore
pub async fn run(self, turns: Vec<Message>) -> RunOutcome<S::Output>
```

Runs a conversation that has already begun. Pass the messages after the system prompt, which the builder writes.

### run_streamed

```rust,ignore
pub async fn run_streamed(
    self,
    turns: Vec<Message>,
    on_event: &mut (dyn FnMut(crate::runner::RunnerEvent) + Send),
) -> RunOutcome<S::Output>
```

Does the same as [`run`](#run) and reports each event to `on_event`.

The result is the same as without streaming. Show [`RunnerEvent::AnswerDelta`](runner-and-outcomes.md#runnerevent) to a person, not `TokenDelta`.

### run_gated

```rust,ignore
pub async fn run_gated(
    self,
    turns: Vec<Message>,
    gate: &mut (dyn FnMut(&str, &Value) -> ToolGate + Send),
) -> GatedBuilderRun<S>
```

Does the same as [`run`](#run) and asks `gate` before each tool runs.

If the gate returns [`ToolGate::Suspend`](runner-and-outcomes.md#toolgate), the tool does not run, and you get the session back to store it.

```rust,ignore
let outcome = AgenticBuilder::text(
    provider,
    ChatParams::new("m"),
    RunContext::new(&caller, &recorder),
)
.ask_gated("issue the refund", &mut |tool, _input| match tool {
    "issue_refund" => ToolGate::Suspend,
    _ => ToolGate::Execute,
})
.await;
if let GatedBuilderRun::Suspended { tool, session, .. } = outcome {
    // The session comes back with the pause, so you can store it.
    let _parked = session.checkpoint();
    let _ = tool;
}
```

### ask_gated

```rust,ignore
pub async fn ask_gated(
    self,
    question: impl Into<String>,
    gate: &mut (dyn FnMut(&str, &Value) -> ToolGate + Send),
) -> GatedBuilderRun<S>
```

Does the same as [`ask`](#ask) and asks `gate` before each tool runs.

### ask_streamed

```rust,ignore
pub async fn ask_streamed(
    self,
    question: impl Into<String>,
    on_event: &mut (dyn FnMut(crate::runner::RunnerEvent) + Send),
) -> RunOutcome<S::Output>
```

Does the same as [`ask`](#ask) and reports each event to `on_event`.

### resume

```rust,ignore
pub async fn resume(self, checkpoint: SessionCheckpoint) -> RunOutcome<S::Output>
```

Continues a run that was paused, also in another process.

Configure the builder exactly as before: the same tools, the same limits, the same instructions. A checkpoint contains the conversation and not the configuration, so most differences go unnoticed. The easiest way is one function that both places call.

If the run waits for a tool that the builder does not have, it is refused as [`RunError::Misconfigured`](runner-and-outcomes.md#runerror).

### resume_streamed

```rust,ignore
pub async fn resume_streamed(
    self,
    checkpoint: SessionCheckpoint,
    on_event: &mut (dyn FnMut(crate::runner::RunnerEvent) + Send),
) -> RunOutcome<S::Output>
```

Does the same as [`resume`](#resume) and reports each event to `on_event`.

### resume_gated

```rust,ignore
pub async fn resume_gated(
    self,
    checkpoint: SessionCheckpoint,
    gate: &mut (dyn FnMut(&str, &Value) -> ToolGate + Send),
) -> GatedBuilderRun<S>
```

Does the same as [`resume`](#resume) and asks `gate` before each tool runs.

Use it whenever the run started with a gate. With [`resume`](#resume), every further tool would run without a question.

### assemble

```rust,ignore
pub fn assemble(
    self,
    turns: Vec<Message>,
) -> Result<Assembly<'a, S>, Box<RunOutcome<S::Output>>>
```

Returns the session and the parts of the runner, so that you can drive them yourself.

Use it to cancel a run. If you drop the future of [`ask`](#ask) or [`run`](#run), the session goes with it, and the record ends without a reason. Here the session is yours, so you can call [`AgenticSession::stop_now`](sessions.md#stop_now) with [`StopReason::Cancelled`](limits-and-prices.md#stopreason).

```rust,ignore
let (mut session, parts) = AgenticBuilder::text(
    provider,
    ChatParams::new("m"),
    RunContext::new(&caller, &recorder),
)
.assemble(vec![Message::user("audit this host")])
.expect("the run is wired");
let runner = parts.runner();

tokio::select! {
    outcome = runner.run(&mut session) => { let _ = outcome; }
    () = shutdown => {
        // The session is still there, although the run was dropped.
        session.stop_now(StopReason::Cancelled);
    }
}
```

**Errors.** Returns the outcome of a refused run if native function calling is set up on one side only.

### assemble_resumed

```rust,ignore
pub fn assemble_resumed(
    self,
    checkpoint: SessionCheckpoint,
) -> Result<Assembly<'a, S>, Box<RunOutcome<S::Output>>>
```

Does the same as [`assemble`](#assemble) for a run that was paused.

**Errors.** Returns an outcome under the same conditions as [`assemble`](#assemble), and if the run waits for a tool that the builder does not have.

## AgenticRunner

Runs a [`SessionConfig`](sessions.md#sessionconfig) that you assembled yourself.

Use it for your own [`Protocol`](protocol-and-conclusions.md#protocol). With the protocol of this crate, [`AgenticBuilder`](#agenticbuilder) does more for you, because it also writes the system prompt.

One runner is used for one run. Creating it is cheap.

### new

```rust,ignore
pub fn new(
    config: SessionConfig<P>,
    provider: &'a dyn Provider,
    registry: &'a ToolRegistry,
    params: ChatParams,
    context: RunContext<'a>,
) -> AgenticRunner<'a, P>
```

Takes the configured session, the model, the tools, the parameters and the context of the run.

### with_context_strategy

```rust,ignore
pub fn with_context_strategy(self, strategy: &'a dyn ContextStrategy) -> AgenticRunner<'a, P>
```

Shortens the conversation before a model call when it grows too long. Long runs need this, because every tool result stays in the conversation.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: &'a dyn crate::ledger::SpendLedger) -> AgenticRunner<'a, P>
```

Adds a limit that covers many runs, such as a budget per customer.

[`Bounds`](limits-and-prices.md#bounds) limit this run only. The ledger is asked before every model call, the first one included.

### assemble

```rust,ignore
pub fn assemble(self, transcript: Vec<Message>) -> (AgenticSession<P>, Runner<'a>)
```

Returns the session and the runner, so that you can drive them yourself.

Use it to stream, ask for approval or cancel a run that has your own [`Protocol`](protocol-and-conclusions.md#protocol). Everything a [`Runner`](runner-and-outcomes.md#runner) can do is then available.

```rust,ignore
let (mut session, runner) = runner.assemble(transcript);
let outcome = runner
    .run_gated(&mut session, &mut |tool, _input| match tool {
        "issue_refund" => ToolGate::Suspend,
        _ => ToolGate::Execute,
    })
    .await;
```

### assemble_resumed

```rust,ignore
pub fn assemble_resumed(
    self,
    checkpoint: SessionCheckpoint,
) -> (AgenticSession<P>, Runner<'a>)
```

Does the same as [`assemble`](#assemble-1) for a run that was paused. The conversation comes from the checkpoint.

### run

```rust,ignore
pub async fn run(self, transcript: Vec<Message>) -> RunOutcome<P::Output>
```

Runs the conversation until it finishes, stops or fails.

## GatedBuilderRun

How a run with a gate ended: with an outcome, or waiting for a decision.

[`AgenticBuilder::run_gated`](#run_gated) returns it. Handle both cases. A run that waits has not finished and has not failed.

| Case | What it means |
| --- | --- |
| `Completed(RunOutcome<S::Output>)` | The run ended. The outcome says how. |
| `Suspended { tool, input, usage, attributions, session }` | The gate stopped a tool call. The tool did not run, and neither did any other call of the same reply. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Suspended.tool` | `String` | The tool the model asked for. |
| `Suspended.input` | `Value` | The input the model chose for it. |
| `Suspended.usage` | `crate::step::Usage` | What the run has used so far. |
| `Suspended.attributions` | `Vec<crate::step::Attribution>` | The models that answered so far. |
| `Suspended.session` | `Box<AgenticSession<JsonProtocol<S>>>` | The session, still waiting for this call. Store its `checkpoint`. When the decision arrives, continue the session and feed it the result, or a refusal. |

## Assembly

```rust,ignore
pub type Assembly<'a, S> = (AgenticSession<JsonProtocol<S>>, RunnerParts<'a>)
```

What [`AgenticBuilder::assemble`](#assemble) returns: the session and the parts of the runner.

## RunnerParts

The tools, the model and the settings of a run. Create a [`Runner`](runner-and-outcomes.md#runner) from it with [`runner`](#runner).

Keep it alive while the runner works, because the runner borrows the tools from it. It can be used for several sessions.

### runner

```rust,ignore
pub fn runner(&self) -> Runner<'_>
```

Creates a runner with the context strategy and the spend ledger of the builder.

## native_toolset

```rust,ignore
pub fn native_toolset<S: FinishSpec>(registry: &ToolRegistry, spec: &S) -> Vec<Value>
```

Returns the tools and the conclusion in the form that function calling needs.

Give the list to your provider with `with_native_tools`, and call [`AgenticBuilder::native_tools`](#native_tools) on the run. Create it after the last tool was added, because later ones are not in it.

## Next steps

* [Quickstart](../../get-started/quickstart.md)
* [Return a typed conclusion](../../get-started/typed-conclusions.md)
