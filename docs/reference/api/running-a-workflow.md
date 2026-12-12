<!-- description: Run a workflow, limit it, pause it and continue it. -->
<!-- tags: polarstrike-agentic, API -->

# Running a workflow

`polarstrike_agentic::graph`

Run a workflow, limit it, pause it and continue it.

| Name | What it is for |
| --- | --- |
| [`GraphRunner`](#graphrunner) | Runs a workflow to its outcome |
| [`GraphOutcome`](#graphoutcome) | How a workflow ended |
| [`GraphBounds`](#graphbounds) | The limits of one run of a workflow |
| [`GraphSession`](#graphsession) | One run of a workflow that you move forward yourself |
| [`GraphTurn`](#graphturn) | What the session needs from you next |
| [`GraphCheckpoint`](#graphcheckpoint) | A workflow that waits, as plain data |
| [`GraphRecorder`](#graphrecorder) | The place where the record of a workflow is stored |
| [`InMemoryGraphRecorder`](#inmemorygraphrecorder) | Keeps the record in memory |
| [`GraphEvent`](#graphevent) | Something that happened while a workflow ran |
| [`GraphStopReason`](#graphstopreason) | Why a workflow ended before its end |
| [`NodeRecordKind`](#noderecordkind) | What an entry of the record is about |
| [`NodeRecord`](#noderecord) | One entry in the record of a workflow |
| [`NodeOutcome`](#nodeoutcome) | The update of one step, to feed back into the session |
| [`GraphRecorderError`](#graphrecordererror) | An entry of the record could not be stored |
| [`GraphError`](#grapherror) | Why a workflow failed |
| [`GraphSessionError`](#graphsessionerror) | The session was given something it did not ask for |

## GraphRunner

Runs a workflow to its outcome.

### new

```rust,ignore
pub fn new() -> GraphRunner<'a>
```

Creates a runner without a record. Add one with [`with_recorder`](#with_recorder).

### with_recorder

```rust,ignore
pub fn with_recorder(self, recorder: &'a dyn GraphRecorder) -> GraphRunner<'a>
```

Stores what happens. If that fails, the workflow ends.

### with_caller

```rust,ignore
pub fn with_caller(self, caller: &'a crate::tool::Caller) -> GraphRunner<'a>
```

Sets who the workflow acts for.

Every entry of the record carries the id of the run, the realm and the principal, and the steps receive them too. Permissions are not passed on. Set them on the step that needs them, with [`AgenticNode::for_caller_from`](workflow-steps.md#for_caller_from).

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(
    self,
    ledger: std::sync::Arc<dyn crate::ledger::SpendLedger>,
) -> GraphRunner<'a>
```

Adds a limit that covers many runs. It applies to every step that runs a model, also in inner workflows.

### run

```rust,ignore
pub async fn run<S>(&self, session: &mut GraphSession<'_, S>) -> GraphOutcome<S>
where
    S: GraphState + Serialize + DeserializeOwned,
```

Runs the workflow until it finishes, stops, waits or fails.

### run_streamed

```rust,ignore
pub async fn run_streamed<S>(
    &self,
    session: &mut GraphSession<'_, S>,
    on_event: &mut (dyn FnMut(GraphEvent) + Send),
) -> GraphOutcome<S>
where
    S: GraphState + Serialize + DeserializeOwned,
```

Does the same as [`run`](#run) and reports each event to `on_event`.

## GraphOutcome

How a workflow ended. Handle all four cases. One that waits for a person is not over.

| Case | What it means |
| --- | --- |
| `Finished { state }` | It reached its end. That does not mean that every step worked, only that none of them ended the workflow. |
| `Stopped { reason, state }` | It reached a limit or was cancelled. |
| `Interrupted { nodes, checkpoint }` | It waits for a person. Store the checkpoint and continue later with [`GraphSession::resume`](#resume). |
| `Failed { error, state }` | A step failed, or the record could not be stored. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Finished.state` | `S` | The state at the end. |
| `Stopped.reason` | `GraphStopReason` | Which limit it was. |
| `Stopped.state` | `S` | The state with everything done so far. |
| `Interrupted.nodes` | `Vec<String>` | The steps that run after the decision. |
| `Interrupted.checkpoint` | `GraphCheckpoint<S>` | The workflow as data that you can store. |
| `Failed.error` | `GraphError` | What went wrong. |
| `Failed.state` | `S` | The state before the step that failed. |

## GraphBounds

The limits of one run of a workflow. Start from `GraphBounds::default()` and change what you need.

| Field | Type | What it holds |
| --- | --- | --- |
| `max_super_steps` | `u32` | How many rounds there may be. Steps that run at the same time are one round. Default: 50. |
| `max_node_visits` | `u32` | How often one step may run. Default: 25. |
| `max_frontier` | `usize` | How many steps may run at the same time. Default: 32. |
| `wall_clock` | `Duration` | How long the workflow may work. Default: 600 seconds. |
| `max_total_tokens` | `u64` | How many tokens all steps may use together. Default: 1,000,000. |
| `max_cost_micros` | `u64` | What all steps may cost together, in millionths of your currency. Default: 20,000,000, which is 20.00. It needs prices, here or on the steps. |
| `pricing` | `Option<crate::bounds::PricingTable>` | The prices for the whole workflow. With `None`, the default, the cost is the sum of what the steps report. With a table, the workflow calculates it itself and ignores what they report. |

### with_max_super_steps

```rust,ignore
pub const fn with_max_super_steps(self, steps: u32) -> GraphBounds
```

Limits how many rounds there may be.

### with_max_node_visits

```rust,ignore
pub const fn with_max_node_visits(self, visits: u32) -> GraphBounds
```

Limits how often one step may run. This ends a loop that never finishes.

### with_max_frontier

```rust,ignore
pub const fn with_max_frontier(self, width: usize) -> GraphBounds
```

Limits how many steps may run at the same time.

### with_wall_clock

```rust,ignore
pub const fn with_wall_clock(self, limit: Duration) -> GraphBounds
```

Limits how long the workflow may work. The time it waits for a person does not count.

### with_max_total_tokens

```rust,ignore
pub const fn with_max_total_tokens(self, tokens: u64) -> GraphBounds
```

Limits the tokens of all steps together.

### with_max_cost_micros

```rust,ignore
pub const fn with_max_cost_micros(self, micros: u64) -> GraphBounds
```

Limits what all steps may cost together, in millionths of your currency. It needs prices.

### with_pricing

```rust,ignore
pub fn with_pricing(self, pricing: crate::bounds::PricingTable) -> GraphBounds
```

Sets prices for the whole workflow. The cost that the steps report is then ignored, so nothing is counted twice.

### cost_ceiling_is_enforceable

```rust,ignore
pub fn cost_ceiling_is_enforceable(&self) -> bool
```

Returns `true` if the workflow has prices of its own.

`false` means that the limit on cost works only if the runs in the steps have prices.

## GraphSession

One run of a workflow that you move forward yourself.

It never runs a step. It returns a [`GraphTurn`](#graphturn) that says what has to happen next. You do it and feed the updates back. [`GraphRunner`](#graphrunner) does this for you in the usual case.

### new

```rust,ignore
pub fn new(graph: &'g Graph<S>, bounds: GraphBounds, initial_state: S) -> GraphSession<'g, S>
```

Starts a run with a state.

### graph

```rust,ignore
pub fn graph(&self) -> &Graph<S>
```

Returns the workflow.

### state

```rust,ignore
pub fn state(&self) -> &S
```

Returns the current state.

### super_step

```rust,ignore
pub fn super_step(&self) -> u32
```

Returns how many rounds are complete.

### into_state

```rust,ignore
pub fn into_state(self) -> S
```

Returns the state by value.

### drain_records

```rust,ignore
pub fn drain_records(&self) -> Vec<NodeRecord>
```

Returns the entries of the record since the last call and removes them from the session. Store them, because nobody else does when you drive the session yourself.

### accrue_usage

```rust,ignore
pub fn accrue_usage(&self, usage: &Usage)
```

Adds what a step spent, so that the limits see it.

### usage

```rust,ignore
pub fn usage(&self) -> Usage
```

Returns what all steps have spent.

### record_ran

```rust,ignore
pub fn record_ran(&self, node: &str, duration: Option<Duration>)
```

Writes into the record that a step ran, without moving on.

Use it when one of several steps failed and the others had already run. Their work then appears in the record.

### remaining_wall_clock

```rust,ignore
pub fn remaining_wall_clock(&self) -> Duration
```

Returns how much time is left. Use it as a limit for the steps you run yourself.

### record_note

```rust,ignore
pub fn record_note(&self, note: &str)
```

Writes a note into the record. The run does not move.

### stop_now

```rust,ignore
pub fn stop_now(&self, reason: GraphStopReason) -> GraphTurn
```

Ends the run from your side and writes the reason into the record. Use [`GraphStopReason::Cancelled`](#graphstopreason) when someone decided to stop.

### record_failure

```rust,ignore
pub fn record_failure(&self, node: &str, message: &str)
```

Writes into the record that a step failed.

### start

```rust,ignore
pub fn start(&self) -> GraphTurn
```

Returns what the session needs next. Call it first, also for a run that continues from a checkpoint.

### feed_node_results

```rust,ignore
pub fn feed_node_results(
    &self,
    outcomes: Vec<NodeOutcome<S>>,
) -> Result<GraphTurn, GraphSessionError>
```

Takes the updates of all steps and returns the next turn. Feed them in the order of [`GraphTurn::RunNodes`](#graphturn).

**Errors.** Returns [`GraphSessionError::NotAwaitingResults`](#graphsessionerror) if the session does not wait for updates, and [`GraphSessionError::SessionOver`](#graphsessionerror) if the run has ended.

### resume_from_interrupt

```rust,ignore
pub fn resume_from_interrupt(
    &self,
    decision: Option<S::Update>,
) -> Result<GraphTurn, GraphSessionError>
```

Continues after a pause. If the decision changes something, pass it as an update. It is applied before the next step runs.

**Errors.** Returns [`GraphSessionError::NotAwaitingHuman`](#graphsessionerror) if the session does not wait for a decision, and [`GraphSessionError::SessionOver`](#graphsessionerror) if the run has ended.

### checkpoint

```rust,ignore
pub fn checkpoint(&self) -> GraphCheckpoint<S>
```

Returns the run as data that you can store. The session can still be used.

### resume

```rust,ignore
pub fn resume(
    graph: &'g Graph<S>,
    bounds: GraphBounds,
    checkpoint: GraphCheckpoint<S>,
) -> GraphSession<'g, S>
```

Continues a run from a checkpoint with a workflow that you build again. Time, tokens and cost count on.

## GraphTurn

What the session needs from you next.

| Case | What it means |
| --- | --- |
| `RunNodes(Vec<String>)` | Run these steps with the current state and pass their updates to [`GraphSession::feed_node_results`](#feed_node_results). Several steps can run at the same time. |
| `Interrupted(Vec<String>)` | Ask a person before these steps run. Then call [`GraphSession::resume_from_interrupt`](#resume_from_interrupt). |
| `Finished` | The workflow reached its end. Read the result with [`GraphSession::state`](#state). |
| `Stopped(GraphStopReason)` | The workflow reached a limit. |

## GraphCheckpoint

A workflow that waits, as plain data. Write it as JSON and continue it later with [`GraphSession::resume`](#resume).

It contains the state and the position. It does not contain the steps, so build the same workflow again. Protect the place where you store it, because whoever changes it can change what the workflow believes has happened.

| Field | Type | What it holds |
| --- | --- | --- |
| `state` | `S` | The state at the pause. |
| `consumed` | `Duration` | The time the workflow has worked, without the pauses. |
| `pending_records` | `Vec<NodeRecord>` | Entries of the record that were not yet taken with [`GraphSession::drain_records`](#drain_records). |
| `usage` | `Usage` | What the workflow has spent so far. |

## GraphRecorder

The place where the record of a workflow is stored. Implement it over your database.

### record

```rust,ignore
async fn record(&self, record: &NodeRecord) -> Result<(), GraphRecorderError>
```

Stores one entry.

**Errors.** Return a [`GraphRecorderError`](#graphrecordererror) if it was not stored. The workflow then ends, because nothing may go on without a record.

You have to write it yourself.

## InMemoryGraphRecorder

Keeps the record in memory. Good for tests.

It never forgets anything, so in a service that runs for a long time it would fill the memory.

### new

```rust,ignore
pub fn new() -> InMemoryGraphRecorder
```

Creates an empty one.

### len

```rust,ignore
pub fn len(&self) -> usize
```

Returns how many entries there are.

### is_empty

```rust,ignore
pub fn is_empty(&self) -> bool
```

Returns `true` if there are no entries.

### records

```rust,ignore
pub fn records(&self) -> Vec<NodeRecord>
```

Returns a copy of all entries in order.

## GraphEvent

Something that happened while a workflow ran. Use it to show progress.

| Case | What it means |
| --- | --- |
| `SuperStepStarted { super_step, nodes }` | A round begins. All steps in it run at the same time. |
| `NodeFinished { node, duration_ms }` | A step is done. |
| `Interrupted { nodes }` | The workflow waits for a person. |
| `Finished` | The workflow reached its end. |
| `Stopped { reason }` | The workflow reached a limit. |
| `Failed { node, error }` | A step failed, and the workflow ends. |

| Field | Type | What it holds |
| --- | --- | --- |
| `SuperStepStarted.super_step` | `u32` | How many rounds are already complete. |
| `SuperStepStarted.nodes` | `Vec<String>` | The steps of this round. |
| `NodeFinished.node` | `String` | The name of the step. |
| `NodeFinished.duration_ms` | `u64` | How long it took, in milliseconds. |
| `Interrupted.nodes` | `Vec<String>` | The steps that run after the decision. |
| `Stopped.reason` | `GraphStopReason` | Which limit it was. |
| `Failed.node` | `String` | The name of the step. |
| `Failed.error` | `String` | What went wrong. |

## GraphStopReason

Why a workflow ended before its end. New reasons can be added, so end a `match` with `_`.

| Case | What it means |
| --- | --- |
| `SuperStepsExhausted` | There were too many rounds. |
| `NodeVisitCapReached` | One step ran too often. Usually a loop does not come to an end. |
| `FrontierTooWide` | Too many steps would have run at the same time. |
| `WallClockExceeded` | The workflow took too long. |
| `TokenBudgetExhausted` | All steps together used too many tokens. |
| `CostBudgetExhausted` | All steps together cost too much. |
| `Cancelled` | Someone decided to stop. No limit was reached. |

### is_budget

```rust,ignore
pub const fn is_budget(&self) -> bool
```

Returns `true` if the workflow stopped because of tokens or cost.

## NodeRecordKind

What an entry of the record is about.

| Case | What it means |
| --- | --- |
| `Ran` | A step ran. |
| `Interrupted` | The workflow stopped to wait for a person. |
| `Failed` | A step failed. |
| `Note` | A note about the workflow itself, such as its end. |

## NodeRecord

One entry in the record of a workflow.

Use [`run_id`](#noderecord), [`scope`](#noderecord) and [`seq`](#noderecord) together to identify an entry, because [`seq`](#noderecord) starts at 1 in every workflow.

| Field | Type | What it holds |
| --- | --- | --- |
| `seq` | `u32` | The number of the entry, starting at 1. |
| `super_step` | `u32` | The round it belongs to. |
| `node` | `String` | The name of the step, or `__graph__` for a note about the workflow. |
| `kind` | `NodeRecordKind` | What the entry is about. |
| `note` | `Option<String>` | A sentence about what happened. |
| `duration` | `Option<Duration>` | How long the step took. |
| `run_id` | `Option<String>` | The id of the run. It is empty if [`GraphRunner::with_caller`](#with_caller) was not used. |
| `realm` | `Option<String>` | The customer or workspace of the run. |
| `principal` | `Option<String>` | The person or service the run acted for. |
| `recorded_at_ms` | `Option<u64>` | When the entry was stored, in milliseconds since 1970. |
| `scope` | `Option<String>` | The names of the workflows around it, such as `review/legal`. It is empty in the outer workflow. |

### new

```rust,ignore
pub fn new(seq: u32, super_step: u32, node: impl Into<String>, kind: NodeRecordKind) -> NodeRecord
```

Creates an entry, for example for a test.

### with_note

```rust,ignore
pub fn with_note(self, note: impl Into<String>) -> NodeRecord
```

Adds a sentence about what happened.

### with_duration

```rust,ignore
pub fn with_duration(self, duration: Duration) -> NodeRecord
```

Adds how long the step took.

### stamped

```rust,ignore
pub fn stamped(
    self,
    run_id: Option<&str>,
    realm: Option<&str>,
    principal: Option<&str>,
    recorded_at_ms: Option<u64>,
) -> NodeRecord
```

Adds who the run acted for and when. [`GraphRunner`](#graphrunner) does this. Do it yourself if you drive a session by hand.

## NodeOutcome

The update of one step, to feed back into the session.

| Field | Type | What it holds |
| --- | --- | --- |
| `node` | `String` | The name of the step. |
| `update` | `S::Update` | Its update. |
| `duration` | `Option<Duration>` | How long it took, if you measured it. |

## GraphRecorderError

An entry of the record could not be stored.

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> GraphRecorderError
```

Creates an error with a message.

### message

```rust,ignore
pub fn message(&self) -> &str
```

Returns the message.

## GraphError

Why a workflow failed.

| Case | What it means |
| --- | --- |
| `NodeFailed { node, message }` | A step failed. |
| `UnknownNode(String)` | A function for the next step returned a name that does not exist. |
| `Session(GraphSessionError)` | The session was driven in the wrong order. With a [`GraphRunner`](#graphrunner) this does not happen. |
| `Recorder(GraphRecorderError)` | An entry of the record could not be stored. |

| Field | Type | What it holds |
| --- | --- | --- |
| `NodeFailed.node` | `String` | The name of the step. |
| `NodeFailed.message` | `String` | What went wrong. |

## GraphSessionError

The session was given something it did not ask for. This is a mistake in the code that drives it.

| Case | What it means |
| --- | --- |
| `NotAwaitingResults` | Updates were fed, but the session does not wait for any. |
| `NotAwaitingHuman` | A decision was given, but the session does not wait for one. |
| `SessionOver` | The run has already ended. |

## Next steps

* [Limit and record a workflow](../../workflows/limit-and-record-a-workflow.md)
* [Wait for a person](../../workflows/wait-for-a-person.md)
