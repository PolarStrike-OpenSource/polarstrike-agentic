<!-- description: Run a session to its end, and every way it can end. -->
<!-- tags: polarstrike-agentic, API -->

# Runner and outcomes

`polarstrike_agentic::runner`

The loop that does the work: it calls the model, runs the tools and gives the results to a session until the session is done.

A [`Runner`](#runner) cannot be created without a [`Caller`](tools.md#caller), which says who the run acts for, and a [`Recorder`](records-and-usage.md#recorder), which stores what it did. Both belong to the [`RunContext`](#runcontext). If you want no record, say so with [`DiscardRecorder`](records-and-usage.md#discardrecorder).

| Name | What it is for |
| --- | --- |
| [`Runner`](#runner) | Drives a session with a model and tools |
| [`RunContext`](#runcontext) | Who a run acts for, and where its record goes |
| [`RunOutcome`](#runoutcome) | How a run ended: with a result, at a limit, or with an error |
| [`ToolGate`](#toolgate) | The decision about one tool call |
| [`GatedRun`](#gatedrun) | How a run with a gate ended: with an outcome, or waiting for a decision |
| [`RunnerEvent`](#runnerevent) | Something that happened during a streamed run |
| [`RunError`](#runerror) | Why a run failed |

## Runner

Drives a session with a model and tools.

[`AgenticBuilder`](build-and-ask.md#agenticbuilder) creates one for you. Create it yourself when you hold the session, for example to run the next question in the same conversation or to cancel.

### new

```rust,ignore
pub fn new(
    provider: &'a dyn Provider,
    registry: &'a ToolRegistry,
    params: ChatParams,
    context: RunContext<'a>,
) -> Runner<'a>
```

Takes the model, the tools, the parameters and the context of the run.

### recorder

```rust,ignore
pub fn recorder(&self) -> &'a dyn Recorder
```

Returns where the steps are stored.

### with_context_strategy

```rust,ignore
pub fn with_context_strategy(self, strategy: &'a dyn ContextStrategy) -> Runner<'a>
```

Shortens the conversation before a model call when it grows too long.

If it is still too long afterwards, the record gets a note, and [`run_streamed`](#run_streamed) reports [`RunnerEvent::ContextOverBudget`](#runnerevent). There is also a note when the strategy recognizes no tool results at all, which usually means that its fence differs from the one of the run.

### with_spend_ledger

```rust,ignore
pub fn with_spend_ledger(self, ledger: &'a dyn crate::ledger::SpendLedger) -> Runner<'a>
```

Adds a limit that covers many runs.

The ledger is asked before every model call. If it refuses, the run stops with [`StopReason::LedgerDenied`](limits-and-prices.md#stopreason), and the reason is in the record.

### run

```rust,ignore
pub async fn run<P: Protocol>(&self, session: &mut AgenticSession<P>) -> RunOutcome<P::Output>
```

Drives the session until it finishes, stops or fails.

A tool that fails does not end the run. The model reads the error and can go on. A model that fails ends it. Each step is stored as it happens, so the record is complete even after a crash.

A call that is still running when the time is up is abandoned, and the run stops with [`StopReason::WallClockExceeded`](limits-and-prices.md#stopreason).

### run_streamed

```rust,ignore
pub async fn run_streamed<P: Protocol>(
    &self,
    session: &mut AgenticSession<P>,
    on_event: &mut (dyn FnMut(RunnerEvent) + Send),
) -> RunOutcome<P::Output>
```

Does the same as [`run`](#run) and reports each event to `on_event`. The result is the same as without streaming.

### run_gated

```rust,ignore
pub async fn run_gated<P: Protocol>(
    &self,
    session: &mut AgenticSession<P>,
    gate: &mut (dyn FnMut(&str, &serde_json::Value) -> ToolGate + Send),
) -> GatedRun<P::Output>
```

Does the same as [`run`](#run) and asks `gate` before each tool runs.

If the gate returns [`ToolGate::Suspend`](#toolgate), the run ends as [`GatedRun::Suspended`](#gatedrun) and the tool did not run. If the model asked for several tools at once, the gate sees them before any of them runs, and one `Suspend` stops them all.

```rust,ignore
let outcome = runner
    .run_gated(session, &mut |tool, _input| match tool {
        "issue_refund" => ToolGate::Suspend,
        _ => ToolGate::Execute,
    })
    .await;
if let GatedRun::Suspended { tool, input, .. } = outcome {
    // Store `session.checkpoint()`. A run that continues arrives here again.
    let _ = (tool, input);
}
```

## RunContext

Who a run acts for, and where its record goes. Every run needs one.

```rust,ignore
use polarstrike_agentic::prelude::*;

let caller = Caller::new("investigation-8f21")
    .with_realm("acme")
    .with_principal("user:dana")
    .with_permissions(["alerts:read"]);
let recorder = InMemoryRecorder::new();
let context = RunContext::new(&caller, &recorder);
assert_eq!(context.caller().realm(), Some("acme"));
```

### new

```rust,ignore
pub fn new(caller: &'a Caller, recorder: &'a dyn Recorder) -> RunContext<'a>
```

Creates the context of a run for `caller`, with `recorder` as the place for its steps.

### within

```rust,ignore
pub fn within(self, scope: &'a str) -> RunContext<'a>
```

Writes a name into the `scope` of every step.

Use it when you drive a run inside another one and both write to the same recorder. Both count their steps from 1, and the scope tells them apart. [`DelegateTool`](typed-tools-and-delegates.md#delegatetool) does this for you.

### scope

```rust,ignore
pub fn scope(&self) -> Option<&'a str>
```

Returns the name set with [`within`](#within).

### caller

```rust,ignore
pub fn caller(&self) -> &'a Caller
```

Returns who the run acts for.

### recorder

```rust,ignore
pub fn recorder(&self) -> &'a dyn Recorder
```

Returns where the steps are stored.

## RunOutcome

How a run ended: with a result, at a limit, or with an error.

The compiler makes you handle all three. Do not combine the last two into one, because a stop is expected and a failure is not.

| Case | What it means |
| --- | --- |
| `Finished { output, usage, attributions }` | The model concluded, and the conclusion passed your check. |
| `Stopped { reason, usage, attributions }` | The run reached a limit or was cancelled. There is no result, also not a partial one. |
| `Failed { error, usage, attributions }` | Something outside the run went wrong, such as a model that cannot be reached. The steps up to this point are in the record. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Finished.output` | `F` | The result. |
| `Finished.usage` | `Usage` | What the run used. |
| `Finished.attributions` | `Vec<Attribution>` | The models that answered, in the order of their first answer. |
| `Stopped.reason` | `StopReason` | Which limit it was. |
| `Stopped.usage` | `Usage` | What the run used. |
| `Stopped.attributions` | `Vec<Attribution>` | The models that answered, in the order of their first answer. |
| `Failed.error` | `RunError` | What went wrong. |
| `Failed.usage` | `Usage` | What the run used. |
| `Failed.attributions` | `Vec<Attribution>` | The models that answered, in the order of their first answer. |

### output

```rust,ignore
pub fn output(&self) -> Option<&F>
```

Returns the result, or `None` if the run stopped or failed.

### into_output

```rust,ignore
pub fn into_output(self) -> Option<F>
```

Returns the result by value, or `None` if the run stopped or failed.

It consumes the outcome. Read [`usage`](#usage) before, because you want to know the cost of a run that did not finish too.

### stop_reason

```rust,ignore
pub fn stop_reason(&self) -> Option<StopReason>
```

Returns the limit that stopped the run. It is `None` for a result and for a failure.

### failure

```rust,ignore
pub fn failure(&self) -> Option<&RunError>
```

Returns what went wrong. It is `None` for a result and for a stop.

### usage

```rust,ignore
pub fn usage(&self) -> Usage
```

Returns what the run used, however it ended.

### attributions

```rust,ignore
pub fn attributions(&self) -> &[Attribution]
```

Returns the models that answered, however the run ended.

More than one entry means that the model changed during the run, for example because a fallback took over.

## ToolGate

The decision about one tool call. Your closure for [`Runner::run_gated`](#run_gated) returns it.

| Case | What it means |
| --- | --- |
| `Execute` | Run the tool. |
| `Suspend` | Do not run it. The run stops here, and the session keeps waiting for this call. |

## GatedRun

How a run with a gate ended: with an outcome, or waiting for a decision.

[`Runner::run_gated`](#run_gated) returns it. The session is yours, so it is not part of the value.

| Case | What it means |
| --- | --- |
| `Completed(RunOutcome<F>)` | The run ended. The outcome says how. |
| `Suspended { tool, input, usage, attributions }` | The gate stopped a tool call. The tool did not run. Store the [`AgenticSession::checkpoint`](sessions.md#checkpoint). When the decision arrives, continue the session and feed it the result, or a refusal that the model can read. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Suspended.tool` | `String` | The tool the model asked for. |
| `Suspended.input` | `serde_json::Value` | The input the model chose for it. |
| `Suspended.usage` | `Usage` | What the run has used so far. |
| `Suspended.attributions` | `Vec<Attribution>` | The models that answered so far. |

## RunnerEvent

Something that happened during a streamed run. Use it to show progress.

| Case | What it means |
| --- | --- |
| `ModelRoundStarted` | The model is being called. |
| `ContextOverBudget { report }` | The conversation was shortened and is still longer than you wanted. The model may refuse the next call. |
| `LedgerDenied { reason }` | Your [`SpendLedger`](spend-ledger.md#spendledger) refused the next model call. The run stops with [`StopReason::LedgerDenied`](limits-and-prices.md#stopreason). |
| `TokenDelta(String)` | A piece of the raw reply, with the JSON around the answer. Use it for diagnostics, and `AnswerDelta` for a screen. |
| `AnswerDelta(String)` | New text of the answer, ready to show. Append each piece to the last one. Text that was sent is never taken back. There is none if the reply asks for a tool, or if the protocol cannot read an unfinished reply. |
| `ToolStarted { tool }` | A tool is about to run. |
| `ToolFinished { tool, duration_ms }` | A tool has returned. |
| `Finished` | The run finished with a result. |
| `Stopped { reason }` | The run reached a limit. |
| `Failed` | The run failed. |

| Field | Type | What it holds |
| --- | --- | --- |
| `ContextOverBudget.report` | `CompactionReport` | What was removed, and what is left. |
| `LedgerDenied.reason` | `String` | The reason the ledger gave. |
| `ToolStarted.tool` | `String` | The name of the tool. |
| `ToolFinished.tool` | `String` | The name of the tool. |
| `ToolFinished.duration_ms` | `u64` | How long it took, in milliseconds. |
| `Stopped.reason` | `StopReason` | Which limit it was. |

## RunError

Why a run failed.

| Case | What it means |
| --- | --- |
| `Provider(ProviderError)` | The model did not answer. Wrap the provider in a [`RetryProvider`](retry-fallback-and-cache.md#retryprovider) or a [`FallbackProvider`](retry-fallback-and-cache.md#fallbackprovider) to survive this. |
| `Session(SessionError)` | The session was driven in the wrong order. With a [`Runner`](#runner) this does not happen. |
| `Recorder(RecorderError)` | A step could not be stored. The run ends, because nothing may go on without a record. |
| `Misconfigured(String)` | The parts do not fit together, and the run was refused before the first model call. The message says what is wrong. Usually native function calling was set on one side only: on the run with [`AgenticBuilder::native_tools`](build-and-ask.md#native_tools), but not on the provider, or with other tools. |

## Next steps

* [Outcomes, events and errors](../../reference/outcomes.md)
* [Stream a run](../../running/streaming.md)
