<!-- description: What the record of a run contains, and where it is stored. -->
<!-- tags: polarstrike-agentic, API -->

# Records

What the record of a run contains, and where it is stored.

| Module | What it contains |
| --- | --- |
| `polarstrike_agentic::record` | Where the steps of a run are stored. Each step is stored as soon as it happens. If that fails, the run ends, because nothing may go on without a record. |
| `polarstrike_agentic::step` | What the record of a run contains: the steps, who answered, and what was used. |

| Name | What it is for |
| --- | --- |
| [`Recorder`](#recorder) | The place where steps are stored |
| [`StepRecord`](#steprecord) | One step in the record of a run |
| [`Usage`](#usage) | What a run used: tokens, calls, time and cost |
| [`InMemoryRecorder`](#inmemoryrecorder) | Keeps the steps in memory |
| [`DiscardRecorder`](#discardrecorder) | Stores nothing |
| [`Attribution`](#attribution) | The model that answered, and the provider it came from |
| [`StepKind`](#stepkind) | What a step is about |
| [`RecorderError`](#recordererror) | A step could not be stored |

## Recorder

The place where steps are stored. Implement it over your database.

### record

```rust,ignore
async fn record(&self, step: &StepRecord) -> Result<(), RecorderError>
```

Stores one step. The steps of a run arrive one after another, in order.

If you return an error, the run ends.

You have to write it yourself.

## StepRecord

One step in the record of a run.

Use [`run_id`](#steprecord), [`scope`](#steprecord) and [`seq`](#steprecord) together to identify a step, because [`seq`](#steprecord) starts at 1 in every session. New fields can be added. They are optional, so stored steps stay readable.

| Field | Type | What it holds |
| --- | --- | --- |
| `seq` | `u32` | The number of the step, starting at 1. |
| `kind` | `StepKind` | What the step is about. |
| `tool` | `Option<String>` | The tool, if it is about one. |
| `title` | `String` | A short title, such as `Tool: order_status`. |
| `input` | `Option<Value>` | What the tool received. |
| `evidence` | `Option<Value>` | What came back, shortened to the size you allowed. |
| `note` | `Option<String>` | A sentence about the step. |
| `source` | `String` | Who the step comes from: `model`, `model+tool`, `framework`, or `driver` for a note of your own code. |
| `duration` | `Option<Duration>` | How long it took. |
| `attribution` | `Option<Attribution>` | The model that answered last. It is empty before the first reply. |
| `prompt_version` | `Option<String>` | The version of your prompt. |
| `run_id` | `Option<String>` | The id of the run. |
| `realm` | `Option<String>` | The customer or workspace of the run. |
| `principal` | `Option<String>` | The person or service the run acted for. |
| `recorded_at_ms` | `Option<u64>` | When the step was stored, in milliseconds since 1970. |
| `scope` | `Option<String>` | The name of the specialist that wrote the step. It is empty for the run itself. |

### stamped

```rust,ignore
pub fn stamped(
    self,
    run_id: Option<&str>,
    realm: Option<&str>,
    principal: Option<&str>,
    recorded_at_ms: Option<u64>,
) -> StepRecord
```

Adds who the run acted for and when. `Runner` does this. Do it yourself if you drive a session by hand.

### new

```rust,ignore
pub fn new(seq: u32, kind: StepKind, title: impl Into<String>) -> StepRecord
```

Creates a step, for example for a test. Everything else is empty.

### with_tool

```rust,ignore
pub fn with_tool(self, tool: impl Into<String>) -> StepRecord
```

Adds the name of the tool.

### with_input

```rust,ignore
pub fn with_input(self, input: Value) -> StepRecord
```

Adds what the tool received.

### with_evidence

```rust,ignore
pub fn with_evidence(self, evidence: Value) -> StepRecord
```

Adds what came back.

### with_note

```rust,ignore
pub fn with_note(self, note: impl Into<String>) -> StepRecord
```

Adds a sentence about the step.

### with_source

```rust,ignore
pub fn with_source(self, source: impl Into<String>) -> StepRecord
```

Adds who the step comes from.

### with_duration

```rust,ignore
pub fn with_duration(self, duration: Duration) -> StepRecord
```

Adds how long it took.

### with_attribution

```rust,ignore
pub fn with_attribution(self, attribution: Attribution) -> StepRecord
```

Adds the model that answered.

### with_prompt_version

```rust,ignore
pub fn with_prompt_version(self, version: impl Into<String>) -> StepRecord
```

Adds the version of the prompt.

## Usage

What a run used: tokens, calls, time and cost.

```rust,ignore
use polarstrike_agentic::step::Usage;

let usage = Usage {
    prompt_tokens: 1_200,
    completion_tokens: 300,
    ..Usage::ZERO
};
assert_eq!(usage.total_tokens(), 1_500);
```

| Field | Type | What it holds |
| --- | --- | --- |
| `prompt_tokens` | `u64` | The tokens sent. |
| `completion_tokens` | `u64` | The tokens received. |
| `model_rounds` | `u32` | How many times the model was called. |
| `tool_invocations` | `u32` | How many tool calls there were. |
| `model_time_ms` | `u64` | How long the model worked, in milliseconds. |
| `first_response_ms` | `u64` | How long the first call of the model took, in milliseconds. |
| `tool_time_ms` | `u64` | How long the tools worked, in milliseconds. If several ran at the same time, their times are added. |
| `cost_micros` | `u64` | The cost in millionths of your currency. It is 0 if you set no prices. |
| `cached_tokens` | `u64` | Tokens of replies that came from your own cache. Nothing was paid for them, so they are not in any other number here. |
| `cache_read_tokens` | `u64` | Sent tokens that the provider read from its cache. They cost something and count against the limits. |
| `cache_write_tokens` | `u64` | Sent tokens that the provider stored in its cache. They cost something and count against the limits. |

| Constant | What it is |
| --- | --- |
| `Usage::ZERO` | Nothing used, as a constant. |

### merge_spend

```rust,ignore
pub const fn merge_spend(&self, other: &Usage)
```

Adds the tokens, the time and the cost of another run.

The numbers of model and tool calls are not added, because their limits apply to each run alone.

### since

```rust,ignore
pub const fn since(&self, earlier: &Usage) -> Usage
```

Returns the difference to an earlier value. A result below zero becomes zero.

### total_tokens

```rust,ignore
pub const fn total_tokens(&self) -> u64
```

Returns all tokens that were paid for. The limit on tokens uses this number.

### observed_tokens

```rust,ignore
pub const fn observed_tokens(&self) -> u64
```

Returns all tokens, including those from your own cache.

### cache_hit_percent

```rust,ignore
pub const fn cache_hit_percent(&self) -> u64
```

Returns how much of the sent text the provider read from its cache, in percent.

If it stays near 0 in a long run, the beginning of your prompt changes with every call, and you pay for storing it without a benefit.

## InMemoryRecorder

Keeps the steps in memory. Good for tests.

It never forgets anything, so in a service that runs for a long time it would fill the memory.

### new

```rust,ignore
pub fn new() -> InMemoryRecorder
```

Creates an empty one.

### len

```rust,ignore
pub fn len(&self) -> usize
```

Returns how many steps there are.

### is_empty

```rust,ignore
pub fn is_empty(&self) -> bool
```

Returns `true` if there are no steps.

### steps

```rust,ignore
pub fn steps(&self) -> Vec<StepRecord>
```

Returns a copy of all steps in order.

## DiscardRecorder

Stores nothing.

Every run needs a recorder, so this is how you say that you do not want one. Use it for tests and measurements, not for a run that changes anything.

```rust,ignore
use polarstrike_agentic::record::{DiscardRecorder, Recorder};
let recorder = DiscardRecorder;
// Every step is accepted, and nothing is stored.
assert!(recorder.record(&step).await.is_ok());
```

## Attribution

The model that answered, and the provider it came from.

Both are what the provider reported. They can differ from what you asked for, for example when a fallback took over.

```rust,ignore
use polarstrike_agentic::step::Attribution;

let served = Attribution::new("llama3.2", "ollama");
assert_eq!(served.to_string(), "ollama/llama3.2");
```

| Field | Type | What it holds |
| --- | --- | --- |
| `model` | `String` | The name of the model. |
| `provider` | `String` | The name of the provider. |

### new

```rust,ignore
pub fn new(model: impl Into<String>, provider: impl Into<String>) -> Attribution
```

Creates one from a model and a provider.

## StepKind

What a step is about. New kinds can be added, so end a `match` with `_`.

| Case | What it means |
| --- | --- |
| `Invoke` | A tool ran, or was refused. |
| `Finish` | The model concluded. |
| `Note` | Something worth knowing, such as a limit that was reached, another model that took over, or a suspicious phrase. Requests to repair a reply are not in the record. |

## RecorderError

A step could not be stored.

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> RecorderError
```

Creates an error with a message. Say what was lost and why.

### message

```rust,ignore
pub fn message(&self) -> &str
```

Returns the message.

## Next steps

* [Keep a record of every step](../../operate/records.md)
* [Records and usage](../../reference/record-fields.md)
