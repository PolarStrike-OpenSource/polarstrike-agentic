<!-- description: Move a run forward yourself, store it and continue it later. -->
<!-- tags: polarstrike-agentic, API -->

# Sessions

`polarstrike_agentic::session`

One run as a value that you move forward yourself.

A session never calls a model and never runs a tool. It returns a [`Turn`](#turn) that says what has to happen next. You do it and feed the result back. That is why a session can be tested without a network, stored and continued later, or driven from another machine. `Runner` does this for you in the usual case.

Limits are checked before each turn, so a run that has used them up ends as [`Turn::Stopped`](#turn). A valid conclusion always wins, also in the round that crosses a limit.

| Name | What it is for |
| --- | --- |
| [`AgenticSession`](#agenticsession) | One run that you drive yourself |
| [`Turn`](#turn) | What the session needs from you next |
| [`ModelReply`](#modelreply) | The reply of a model in the form a session reads |
| [`ToolOutcome`](#tooloutcome) | The result of one tool, to feed back into the session |
| [`SessionConfig`](#sessionconfig) | The settings of a session: the protocol, the limits, the markers and the scanners |
| [`SessionCheckpoint`](#sessioncheckpoint) | A paused run as plain data |
| [`SessionError`](#sessionerror) | The session was given something it did not ask for |

## AgenticSession

One run that you drive yourself. Call [`start`](#start), do what the [`Turn`](#turn) asks, feed the result back, and repeat.

### new

```rust,ignore
pub fn new(config: SessionConfig<P>, initial_messages: Vec<Message>) -> AgenticSession<P>
```

Starts a session with a conversation, usually a system prompt and a question. The instructions for the reply have to be in it, because the session does not add them.

### checkpoint

```rust,ignore
pub fn checkpoint(&self) -> SessionCheckpoint
```

Returns the run as data that you can store. The session can still be used.

Steps that you have not taken with [`drain_steps`](#drain_steps) are included.

### resume

```rust,ignore
pub fn resume(config: SessionConfig<P>, checkpoint: SessionCheckpoint) -> AgenticSession<P>
```

Continues a run from a checkpoint with settings that you supply again. Call [`start`](#start) to see what it waits for.

Tokens, cost and working time count on. The pause itself is free.

### remaining_wall_clock

```rust,ignore
pub fn remaining_wall_clock(&self) -> Duration
```

Returns how much time is left.

The session only looks at the time between two turns. Put this as a limit around your own call of the model, and report it with [`stop_now`](#stop_now) if the time runs out.

### messages

```rust,ignore
pub fn messages(&self) -> &[Message]
```

Returns the conversation to send with the next model call.

### record_note

```rust,ignore
pub fn record_note(&self, title: &str, note: &str)
```

Writes a note into the record. The run does not move.

Use it for things only you know, such as the name of the person who approved a call. The note has `driver` as its `source`, so a reader can tell it from what the session saw itself.

### protocol

```rust,ignore
pub fn protocol(&self) -> &P
```

Returns the protocol. You need it to show an answer while it is still arriving.

### usage

```rust,ignore
pub fn usage(&self) -> Usage
```

Returns what the run has used so far.

### attributions

```rust,ignore
pub fn attributions(&self) -> &[Attribution]
```

Returns the models that answered, in the order of their first answer. Each change of model is also a note in the record.

### compact_with

```rust,ignore
pub fn compact_with(&self, strategy: &dyn ContextStrategy) -> CompactionReport
```

Shortens the conversation with a strategy. `Runner` does this before each model call if you gave it one.

### drain_steps

```rust,ignore
pub fn drain_steps(&self) -> Vec<StepRecord>
```

Returns the steps since the last call and removes them from the session. Store them, because nobody else does when you drive the session yourself.

### start

```rust,ignore
pub fn start(&self) -> Turn<P::Output>
```

Returns what the session needs next. Call it first, also for a session that continues from a checkpoint.

Do not call it after [`Turn::Finished`](#turn). The result has already been given to you.

### record_model_latency

```rust,ignore
pub fn record_model_latency(&self, elapsed: Duration)
```

Tells the session how long a model call took. The first one becomes [`Usage::first_response_ms`](records-and-usage.md#usage).

### feed_model_reply

```rust,ignore
pub fn feed_model_reply(
    &self,
    reply: ModelReply<'_>,
) -> Result<Turn<P::Output>, SessionError>
```

Takes a reply of the model and returns the next turn.

A reply that does not fit the format is not an error. The session asks the model to send it again, within the limit for repairs.

**Errors.** Returns [`SessionError::NotAwaitingModel`](#sessionerror) if the session waits for tool results, and [`SessionError::SessionOver`](#sessionerror) if the run has ended.

### feed_tool_result

```rust,ignore
pub fn feed_tool_result(
    &self,
    result: Value,
    duration: Option<Duration>,
) -> Result<Turn<P::Output>, SessionError>
```

Takes the result of a single call and returns the next turn.

**Errors.** Returns the errors of [`feed_tool_results`](#feed_tool_results). That includes [`SessionError::ToolResultCount`](#sessionerror) if the model had asked for more than one tool.

### feed_tool_results

```rust,ignore
pub fn feed_tool_results(
    &self,
    results: Vec<ToolOutcome>,
) -> Result<Turn<P::Output>, SessionError>
```

Takes the results of all calls and returns the next turn.

Feed them in the order of the calls, whatever finished first. Name each one with [`ToolOutcome::for_tool`](#for_tool), so that a wrong order is refused and not recorded.

**Errors.** Returns [`SessionError::ToolResultCount`](#sessionerror) or [`SessionError::ToolResultMismatch`](#sessionerror) if the results do not fit the calls, [`SessionError::NotAwaitingTool`](#sessionerror) if the session waits for the model, and [`SessionError::SessionOver`](#sessionerror) if the run has ended.

### stop_now

```rust,ignore
pub fn stop_now(&self, reason: StopReason) -> Turn<P::Output>
```

Ends the run from your side and writes the reason into the record.

Use [`StopReason::Cancelled`](limits-and-prices.md#stopreason) when someone decided to stop, and [`StopReason::WallClockExceeded`](limits-and-prices.md#stopreason) when your own time limit ran out. A run that has already ended keeps its first reason.

## Turn

What the session needs from you next.

The compiler makes you handle every case. A turn that nobody handles would leave the run hanging.

| Case | What it means |
| --- | --- |
| `CallModel` | Send [`AgenticSession::messages`](#messages) to the model and pass the reply to [`AgenticSession::feed_model_reply`](#feed_model_reply). |
| `RunTools { calls }` | Run these tools and pass their results to [`AgenticSession::feed_tool_results`](#feed_tool_results), in the order of the calls. There is at least one call. You decide whether they run one after another or at the same time. If a tool fails, feed an object such as `{"error": "..."}` as its result. |
| `Finished { output }` | The model concluded, and the conclusion passed the check. |
| `Stopped { reason }` | The run reached a limit. There is no result. |

| Field | Type | What it holds |
| --- | --- | --- |
| `RunTools.calls` | `Vec<ToolCall>` | The calls in the order the model asked for them. |
| `Finished.output` | `F` | The result. |
| `Stopped.reason` | `StopReason` | Which limit it was. |

## ModelReply

The reply of a model in the form a session reads. With a provider of this crate, convert its `ChatReply` with `ModelReply::from(&reply)`.

| Field | Type | What it holds |
| --- | --- | --- |
| `content` | `&'a str` | The text of the reply. The session checks it and never trusts it. |
| `prompt_tokens` | `u64` | The tokens sent, or 0 if the provider did not say. |
| `completion_tokens` | `u64` | The tokens received, or 0 if the provider did not say. |
| `attribution` | `Option<Attribution>` | The model and provider that answered. Without it the record does not say who answered, and the default price applies. |
| `served_from_cache` | `bool` | Whether the reply came from your own cache. Such tokens are counted in [`Usage::cached_tokens`](records-and-usage.md#usage) and not against the limits, because nothing was paid for them. |
| `cache_read_tokens` | `u64` | The sent tokens that the provider read from its cache. They cost less, but they do cost, and they count against the limits. |
| `cache_write_tokens` | `u64` | The sent tokens that the provider stored in its cache. They count against the limits. |

### new

```rust,ignore
pub fn new(content: &'a str, prompt_tokens: u64, completion_tokens: u64) -> ModelReply<'a>
```

Creates a reply from its text and the tokens it used.

### with_cache_tokens

```rust,ignore
pub fn with_cache_tokens(self, read_tokens: u64, write_tokens: u64) -> ModelReply<'a>
```

Adds the tokens that the provider read from its cache and wrote to it.

### with_attribution

```rust,ignore
pub fn with_attribution(self, attribution: Attribution) -> ModelReply<'a>
```

Adds the model and provider that answered.

### served_from_cache

```rust,ignore
pub fn served_from_cache(self) -> ModelReply<'a>
```

Marks the reply as one from your own cache, so that its tokens cost nothing.

## ToolOutcome

The result of one tool, to feed back into the session.

| Field | Type | What it holds |
| --- | --- | --- |
| `result` | `Value` | What the tool returned, or an object with an `error` if it failed. |
| `tool` | `Option<String>` | The name of the tool this result belongs to. Set it with [`for_tool`](#for_tool). |
| `duration` | `Option<Duration>` | How long the tool took, if you measured it. |
| `usage` | `Usage` | What the tool spent on a model. It is zero for most tools. `DelegateTool` reports the cost of its run here. |

### new

```rust,ignore
pub const fn new(result: Value) -> ToolOutcome
```

Creates a result without a time and without a cost.

### for_tool

```rust,ignore
pub fn for_tool(self, tool: impl Into<String>) -> ToolOutcome
```

Says which tool this result belongs to.

Results are matched by position. If you collect them in the order they finish, each one could end up under the wrong call, and nobody would notice. With the name, the session refuses that with [`SessionError::ToolResultMismatch`](#sessionerror).

### with_usage

```rust,ignore
pub const fn with_usage(self, usage: Usage) -> ToolOutcome
```

Adds what the tool spent on a model.

### with_duration

```rust,ignore
pub const fn with_duration(self, duration: Duration) -> ToolOutcome
```

Adds how long the tool took.

## SessionConfig

The settings of a session: the protocol, the limits, the markers and the scanners.

| Field | Type | What it holds |
| --- | --- | --- |
| `protocol` | `P` | How the model has to reply, and how replies are read. |
| `bounds` | `Bounds` | The limits of the run. |
| `tool_result_fence` | `Fence` | The markers around every tool result. |
| `budget_nudge` | `String` | The message that asks the model to conclude when it has used all its tool calls. |
| `output_scanner` | `Option<MarkerScanner>` | Looks for suspicious phrases in the conclusion. A hit becomes a note in the record, before the step with the conclusion. |
| `evidence_scanner` | `Option<MarkerScanner>` | Looks for suspicious phrases in every tool result. It finds an attack even if the model follows it without repeating it. |
| `prompt_version` | `Option<String>` | The version of your prompt. Every step carries it. |

### new

```rust,ignore
pub fn new(protocol: P) -> SessionConfig<P>
```

Creates settings with the default limits and markers, and without scanners.

### with_bounds

```rust,ignore
pub fn with_bounds(self, bounds: Bounds) -> SessionConfig<P>
```

Sets the limits of the run.

### with_tool_result_fence

```rust,ignore
pub fn with_tool_result_fence(self, fence: Fence) -> SessionConfig<P>
```

Changes the markers around tool results.

If you also use an [`EvidenceCompactor`](context-window.md#evidencecompactor), create it with [`EvidenceCompactor::for_fence`](context-window.md#for_fence) and the same fence. Otherwise it finds no tool results to shorten.

### with_budget_nudge

```rust,ignore
pub fn with_budget_nudge(self, nudge: impl Into<String>) -> SessionConfig<P>
```

Changes the message that asks the model to conclude when it has used all its tool calls.

### with_output_scanner

```rust,ignore
pub fn with_output_scanner(self, scanner: MarkerScanner) -> SessionConfig<P>
```

Looks for suspicious phrases in the conclusion.

[`MarkerScanner::recommended`](fences-and-scanners.md#recommended) fits here.

### with_evidence_scanner

```rust,ignore
pub fn with_evidence_scanner(self, scanner: MarkerScanner) -> SessionConfig<P>
```

Looks for suspicious phrases in every tool result.

[`MarkerScanner::for_untrusted_input`](fences-and-scanners.md#for_untrusted_input) fits here. It also looks for text that imitates the markers of this crate, which no honest tool result contains.

### with_prompt_version

```rust,ignore
pub fn with_prompt_version(self, version: impl Into<String>) -> SessionConfig<P>
```

Sets the version of your prompt. Every step carries it.

## SessionCheckpoint

A paused run as plain data. Write it as JSON and continue it later with [`AgenticSession::resume`](#resume).

It contains the conversation, what was used and where the run stands. It does not contain the settings, the tools or the permissions. Your code supplies them again.

Protect the place where you store it. Whoever can change a checkpoint can change what the run believes has happened.

| Field | Type | What it holds |
| --- | --- | --- |
| `messages` | `Vec<Message>` | The conversation so far. |
| `usage` | `Usage` | What the run has used. |
| `consumed` | `Duration` | The time the run has worked, without the pauses. |
| `pending_steps` | `Vec<StepRecord>` | Steps that were not yet taken with [`AgenticSession::drain_steps`](#drain_steps). |
| `attributions` | `Vec<Attribution>` | The models that answered, in the order of their first answer. |

### pending_tools

```rust,ignore
pub fn pending_tools(&self) -> Vec<&str>
```

Returns the names of the tools the run is waiting for, in the order of the calls. The list is empty if it waits for the model.

Show it to the person who decides, or check before you continue that these tools still exist.

## SessionError

The session was given something it did not ask for. This is a mistake in the code that drives it, never one of the model.

| Case | What it means |
| --- | --- |
| `NotAwaitingModel` | A reply was fed, but the session waits for tool results. |
| `NotAwaitingTool` | A tool result was fed, but the session waits for a reply. |
| `SessionOver` | The run has already finished or stopped. |
| `ToolResultCount { expected, given }` | The number of results is not the number of calls. For a tool that could not run, feed an error object. |
| `ToolResultMismatch { position, expected, given }` | A result belongs to another tool than the call at its position. Nothing was recorded, so you can feed the results again in the right order. |

| Field | Type | What it holds |
| --- | --- | --- |
| `ToolResultCount.expected` | `usize` | How many calls there were. |
| `ToolResultCount.given` | `usize` | How many results were fed. |
| `ToolResultMismatch.position` | `usize` | The position that does not fit, counted from 0. |
| `ToolResultMismatch.expected` | `String` | The tool that was called at this position. |
| `ToolResultMismatch.given` | `String` | The tool the result says it belongs to. |

## Next steps

* [Drive the loop yourself](../../running/drive-the-loop.md)
* [Pause, resume and cancel](../../running/pause-and-resume.md)
