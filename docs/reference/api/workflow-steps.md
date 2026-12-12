<!-- description: The kinds of steps, and how a step handles failures. -->
<!-- tags: polarstrike-agentic, API -->

# Workflow steps

`polarstrike_agentic::graph::node`

The steps of a workflow.

[`FnNode`](#fnnode) runs a function, [`AgenticNode`](#agenticnode) runs a model with tools, and [`SubgraphNode`](#subgraphnode) runs another workflow. [`RetryNode`](#retrynode) and [`FallbackNode`](#fallbacknode) wrap a step to handle its failures. For anything else, implement [`Node`](#node).

| Name | What it is for |
| --- | --- |
| [`FnNode`](#fnnode) | A step made from a function |
| [`AgenticNode`](#agenticnode) | A step that runs a model with tools, as a session of its own with its own limits |
| [`SubgraphNode`](#subgraphnode) | A step that runs a whole workflow |
| [`NodeContext`](#nodecontext) | What a step can know about the run it belongs to |
| [`Node`](#node) | A step of a workflow |
| [`RetryNode`](#retrynode) | Runs a step again when it fails |
| [`FallbackNode`](#fallbacknode) | Runs a second step when the first one fails or takes too long |
| [`NodeError`](#nodeerror) | A step failed |

## FnNode

A step made from a function. The function receives a copy of the state.

```rust,ignore
let inc = FnNode::new("inc", |state: Count| async move {
    Ok::<_, NodeError>(if state.0 < 3 { 1 } else { 0 })
});
```

### new

```rust,ignore
pub fn new(name: impl Into<String>, f: F) -> FnNode<S, F, Fut>
```

Creates a step with a name and a function.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> FnNode<S, F, Fut>
```

Changes how long the step may take. The default is 300 seconds.

## AgenticNode

A step that runs a model with tools, as a session of its own with its own limits.

```rust,ignore
let node = AgenticNode::new(
    "answer",
    provider,
    ChatParams::new("gpt-4o-mini"),
    TextAnswer::new(),                       // a text conclusion, no FinishSpec to write
    |s: &S| s.q.clone(),                     // the question, from state
    |outcome, _s: &S| match outcome {        // fold the result into the state
        RunOutcome::Finished { output, .. } => output,
        _ => "(no answer)".to_string(),
    },
)
.instructions_text("You answer in one sentence.");
```

### new

```rust,ignore
pub fn new(
    name: impl Into<String>,
    provider: Arc<dyn Provider>,
    params: ChatParams,
    spec: Spec,
    question: impl Fn(&S) -> String + Send + Sync + 'static,
    map: impl Fn(RunOutcome<Spec::Output>, &S) -> S::Update + Send + Sync + 'static,
) -> AgenticNode<S, Spec>
```

Creates a step that asks a model.

`question` creates the question from the state. `map` turns the outcome into an update. Give a run that stopped or failed an update of its own, or the workflow goes on as if everything had worked.

### for_caller

```rust,ignore
pub fn for_caller(self, caller: Caller) -> AgenticNode<S, Spec>
```

Sets who this step acts for, with permissions.

Without it, the step takes the id, the realm and the principal of the run, but no permissions. The value is the same for every run of the workflow. If the workflow is built once and used often, use [`for_caller_from`](#for_caller_from), because an effect that may happen once would otherwise happen only for the first run.

### for_caller_from

```rust,ignore
pub fn for_caller_from(self, f: impl Fn(&S) -> Caller + Send + Sync + 'static) -> AgenticNode<S, Spec>
```

Creates the caller of this step from the state.

Use it when a step needs permissions. Keep the id of the run in the state, so that each run has its own. If a step needs no permissions, [`GraphRunner::with_caller`](running-a-workflow.md#with_caller) is enough.

### instructions

```rust,ignore
pub fn instructions(self, f: impl Fn(&S) -> String + Send + Sync + 'static) -> AgenticNode<S, Spec>
```

Creates the instructions for the model from the state.

The model trusts them. The state can contain text from outside that an earlier step fetched, so put such text into the question with a [`GroundingBuilder`](prompts-and-templates.md#groundingbuilder).

```rust,ignore
.instructions(|s: &Triage| {
    GroundingBuilder::new("You triage alerts.")
        .trusted("Runbook", RUNBOOK)          // yours, verbatim
        .evidence("Alert", s.alert.clone())   // theirs, fenced
        .build()
})
```

### instructions_text

```rust,ignore
pub fn instructions_text(self, text: impl Into<String>) -> AgenticNode<S, Spec>
```

Sets fixed instructions for the model.

### registry

```rust,ignore
pub fn registry(self, registry: ToolRegistry) -> AgenticNode<S, Spec>
```

Gives the model tools.

### with_context_strategy

```rust,ignore
pub fn with_context_strategy(
    self,
    strategy: std::sync::Arc<dyn crate::context::ContextStrategy>,
) -> AgenticNode<S, Spec>
```

Shortens the conversation of this step when it grows too long.

### with_output_scanner

```rust,ignore
pub fn with_output_scanner(self, scanner: crate::content::MarkerScanner) -> AgenticNode<S, Spec>
```

Looks for suspicious phrases in what the model of this step writes.

### with_evidence_scanner

```rust,ignore
pub fn with_evidence_scanner(self, scanner: crate::content::MarkerScanner) -> AgenticNode<S, Spec>
```

Looks for suspicious phrases in what the tools of this step return.

### with_tool_result_fence

```rust,ignore
pub fn with_tool_result_fence(self, fence: crate::content::Fence) -> AgenticNode<S, Spec>
```

Changes the markers around the tool results of this step.

### with_budget_nudge

```rust,ignore
pub fn with_budget_nudge(self, nudge: impl Into<String>) -> AgenticNode<S, Spec>
```

Changes the message that asks the model to conclude when it has used all its tool calls.

### with_prompt_version

```rust,ignore
pub fn with_prompt_version(self, version: impl Into<String>) -> AgenticNode<S, Spec>
```

Writes the version of your prompt into the record of this step.

### with_bounds

```rust,ignore
pub fn with_bounds(self, bounds: Bounds) -> AgenticNode<S, Spec>
```

Sets the limits of the run in this step.

### with_recorder

```rust,ignore
pub fn with_recorder(self, recorder: Arc<dyn Recorder>) -> AgenticNode<S, Spec>
```

Stores what the model did in this step. The record of the workflow shows only that the step ran.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: Arc<dyn crate::ledger::SpendLedger>) -> AgenticNode<S, Spec>
```

Uses another ledger for this step than for the rest of the workflow. Usually [`GraphRunner::with_spend_ledger`](running-a-workflow.md#with_spend_ledger) is enough, because it covers all steps.

## SubgraphNode

A step that runs a whole workflow.

If the inner workflow reaches a limit or fails, this step fails. If it waits for a person, this step fails too, unless you use [`on_interrupt`](#on_interrupt).

### mapped

```rust,ignore
pub fn mapped(
    name: impl Into<String>,
    graph: Arc<Graph<C>>,
    initial: impl Fn(&S) -> C + Send + Sync + 'static,
    merge: impl Fn(C, &S) -> S::Update + Send + Sync + 'static,
) -> SubgraphNode<S, C>
```

Creates a step with a workflow that has its own type of state.

`initial` creates its state from the outer one, and `merge` turns its result into an update.

```rust,ignore
let inner: Graph<Triage> = Graph::builder()
    .entry("score")
    .add_node(Arc::new(FnNode::new("score", |s: Triage| async move {
        Ok(s.text.len() as u8)
    })))
    .edge("score", END)
    .build()
    .unwrap();

let node = SubgraphNode::mapped(
    "triage",
    Arc::new(inner),
    |p: &Parent| Triage { text: p.question.clone(), score: 0 },
    |child: Triage, _p: &Parent| format!("scored {}", child.score),
);
```

### with_bounds

```rust,ignore
pub fn with_bounds(self, bounds: GraphBounds) -> SubgraphNode<S, C>
```

Sets the limits of the inner workflow.

### with_recorder

```rust,ignore
pub fn with_recorder(self, recorder: Arc<dyn crate::graph::GraphRecorder>) -> SubgraphNode<S, C>
```

Stores the record of the inner workflow in another place. Without it, it goes to the recorder of the outer one.

### for_caller

```rust,ignore
pub fn for_caller(self, caller: Caller) -> SubgraphNode<S, C>
```

Sets who the inner workflow acts for. Without it, it takes the caller of the outer one.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: Arc<dyn crate::ledger::SpendLedger>) -> SubgraphNode<S, C>
```

Uses another ledger for the inner workflow. Without it, it uses the one of the outer workflow.

### on_interrupt

```rust,ignore
pub fn on_interrupt(
    self,
    f: impl Fn(Vec<String>, crate::graph::GraphCheckpoint<C>, &S) -> S::Update
    + Send
    + Sync
    + 'static,
) -> SubgraphNode<S, C>
```

Turns the pause of the inner workflow into an update.

Keep the checkpoint in the outer state. It is then stored with it. Give it back later with [`resuming_from`](#resuming_from).

### resuming_from

```rust,ignore
pub fn resuming_from(
    self,
    f: impl Fn(&S) -> Option<(crate::graph::GraphCheckpoint<C>, Option<C::Update>)>
    + Send
    + Sync
    + 'static,
) -> SubgraphNode<S, C>
```

Continues the inner workflow from a checkpoint in the outer state, with a decision if there is one.

Return `None` to start it from the beginning. A decision for a checkpoint that does not wait for one is an error, so that no approval is lost unnoticed.

### new

```rust,ignore
pub fn new(
    name: impl Into<String>,
    graph: Arc<Graph<S>>,
    merge: impl Fn(S, &S) -> S::Update + Send + Sync + 'static,
) -> SubgraphNode<S, S>
```

Creates a step with a workflow that has the same type of state. It starts with a copy of the outer state, and `merge` turns its result into an update.

### initial

```rust,ignore
pub fn initial(self, f: impl Fn(&S) -> S + Send + Sync + 'static) -> SubgraphNode<S, S>
```

Changes the state with which the inner workflow starts.

## NodeContext

What a step can know about the run it belongs to. Your own [`Node`](#node) receives it.

### anonymous

```rust,ignore
pub fn anonymous() -> NodeContext<'a>
```

Creates one without a caller, for example for a test.

### for_caller

```rust,ignore
pub fn for_caller(caller: Caller) -> NodeContext<'a>
```

Creates one with a caller.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: Arc<dyn crate::ledger::SpendLedger>) -> NodeContext<'a>
```

Adds the ledger of the run.

### caller

```rust,ignore
pub fn caller(&self) -> Option<&Caller>
```

Returns who the run acts for, if the runner was told.

[`AgenticNode`](#agenticnode) takes only the id, the realm and the principal from it, not the permissions.

### run_id

```rust,ignore
pub fn run_id(&self) -> Option<&str>
```

Returns the id of the run.

### scope

```rust,ignore
pub fn scope(&self) -> Option<&str>
```

Returns the names of the workflows around this step, such as `review/legal`. It is `None` in the outer workflow. Write it into records of your own.

### recorder

```rust,ignore
pub fn recorder(&self) -> Option<&'a dyn crate::graph::GraphRecorder>
```

Returns the place for records, if there is one.

### spend_ledger

```rust,ignore
pub fn spend_ledger(&self) -> Option<&Arc<dyn crate::ledger::SpendLedger>>
```

Returns the ledger of the run, if there is one.

## Node

A step of a workflow. Implement it if [`FnNode`](#fnnode) is not enough, for example to report what a step spent.

Several steps can run at the same time with the same state. A step reads it and returns an update.

### name

```rust,ignore
fn name(&self) -> &str
```

Returns the name that the connections use.

You have to write it yourself.

### timeout

```rust,ignore
fn timeout(&self) -> Duration
```

Returns how long the step may take. The default is 300 seconds. After that it fails.

It has a default, so you can leave it out.

### run

```rust,ignore
async fn run(&self, state: &S, context: &NodeContext) -> Result<S::Update, NodeError>
```

Does the work and returns an update.

**Errors.** Returns a [`NodeError`](#nodeerror) if the step fails. The workflow then ends, and the record says where.

You have to write it yourself.

### run_metered

```rust,ignore
async fn run_metered(
    &self,
    state: &S,
    context: &NodeContext,
) -> Result<(S::Update, Usage), NodeError>
```

Does the work and also returns what it spent on a model.

The default calls [`run`](#run) and reports nothing. Write your own if the step calls a model. Otherwise the limits of the workflow do not see the cost.

**Errors.** Returns a [`NodeError`](#nodeerror) if the step fails.

It has a default, so you can leave it out.

## RetryNode

Runs a step again when it fails.

Every error is repeated, also one that will never go away. Each attempt has the full time limit of the step. The name stays the one of the wrapped step, so the connections do not change.

Wrap only steps that can safely run twice.

### new

```rust,ignore
pub fn new(inner: impl Node<S> + 'static) -> RetryNode<S>
```

Wraps a step. Up to 3 more attempts, the first after 500 milliseconds, then twice as long each time.

### with_max_retries

```rust,ignore
pub fn with_max_retries(self, max_retries: u32) -> RetryNode<S>
```

Changes how many more attempts there are.

### with_base_delay

```rust,ignore
pub fn with_base_delay(self, base_delay: Duration) -> RetryNode<S>
```

Changes how long the first wait is.

## FallbackNode

Runs a second step when the first one fails or takes too long.

It has a name of its own. The record does not say which of the two ran, so write that into the state if it matters. If both fail, the error contains both reasons.

### new

```rust,ignore
pub fn new(
    name: impl Into<String>,
    primary: impl Node<S> + 'static,
    fallback: impl Node<S> + 'static,
) -> FallbackNode<S>
```

Creates a step from a preferred one and one for the case that it fails.

## NodeError

A step failed. The workflow ends, unless the step is wrapped in a [`RetryNode`](#retrynode) or a [`FallbackNode`](#fallbacknode).

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> NodeError
```

Creates an error with a message. It appears in the record.

### message

```rust,ignore
pub fn message(&self) -> &str
```

Returns the message.

### with_usage

```rust,ignore
pub fn with_usage(self, usage: Usage) -> NodeError
```

Adds what the step had spent on a model before it failed. Otherwise this cost would be missing from the limits of the workflow.

### usage

```rust,ignore
pub fn usage(&self) -> Usage
```

Returns what the step had spent before it failed.

## Next steps

* [Build a workflow](../../workflows/build-a-workflow.md)
* [Handle failures](../../workflows/handle-failures.md)
