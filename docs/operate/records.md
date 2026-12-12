<!-- description: Store every step of a run in your database as it happens, and send timings to your tracing system. -->
<!-- tags: polarstrike-agentic, Records -->

# Keep a record of every step

When someone asks why the system refunded an order, the record is the answer. Each step is written when it happens: the tool, the input, the result, the model that asked for it and the person the run acted for. A run that cannot write its record does not continue.

## Write steps to your database

Implement `Recorder`. It has one method.

```rust,ignore
use polarstrike_agentic::tool::tool_async_trait;

struct StepTable {
    db: Database, // your own pool
}

#[tool_async_trait]
impl Recorder for StepTable {
    async fn record(&self, step: &StepRecord) -> Result<(), RecorderError> {
        let row = serde_json::to_value(step)
            .map_err(|error| RecorderError::msg(error.to_string()))?;
        self.db
            .insert("run_steps", row)
            .await
            .map_err(|error| RecorderError::msg(error.to_string()))
    }
}
```

`StepRecord` is plain serde data, so one JSON column works. The fields you will want to search are `run_id`, `realm`, `principal`, `tool` and `recorded_at_ms`. [Records and usage](../reference/record-fields.md) lists them all.

Return only after the row is stored. If you return an error, the run ends as `Failed` with `RunError::Recorder`.

> [!NOTE]
> Steps contain the inputs and results of your tools, which can include personal data. Give the table the same protection and retention as the systems the data came from.

## Read a record

```rust,ignore
for step in recorder.steps() {
    let model = step.attribution.map(|served| served.model);
    println!(
        "{} {:?} {} {}",
        step.seq,
        step.kind,
        step.title,
        model.unwrap_or_default()
    );
}
```

| Kind | What it records |
| --- | --- |
| `Invoke` | A tool call: its input, its result or refusal, and how long it took |
| `Finish` | The conclusion |
| `Note` | Something worth knowing: a stop and its reason, a change of model, a phrase a scanner found, an attempt to close a fence |

`seq` starts at 1 in every run. To order the steps of several runs, use `run_id` and `recorded_at_ms`.

A [specialist](../tools/delegation.md#record-the-inner-run) that writes to the same recorder starts at 1 as well. Its steps carry its name in `scope`. So the key for one row is `run_id`, `scope` and `seq` together.

Requests to repair a reply are not recorded as steps. To see them, look at the messages of the session.

## Know which model answered

The model you ask for is not always the one that answers. A fallback may take over, or a gateway may send the request to a newer version. Each step names the model and provider that really served it, as the provider reported them.

If the model changes during a run, the record gets a note about it. `outcome.attributions()` lists every model that took part. Together with the [version of the prompt](../data/prompts.md#give-a-prompt-a-version), this answers the question why last month's results were different.

## Add your own notes

When you [drive a session yourself](../running/drive-the-loop.md), you may know something the session does not:

```rust,ignore
session.record_note("Approved", "user:dana approved the refund");
```

## Choose not to keep one

A recorder is always required. `DiscardRecorder` is the one that keeps nothing. Use it for an experiment, and let a reviewer ask about it anywhere else.

```rust,ignore
let recorder = DiscardRecorder;
```

## Records in a workflow

A workflow has its own, separate record of which step ran when. Attach an implementation of `GraphRecorder` with `GraphRunner::with_recorder`. Here a record is optional, so [do not forget it](../workflows/limit-and-record-a-workflow.md#keep-a-record).

## Memory in a long-lived service

`InMemoryRecorder` keeps everything and never forgets, because a record that loses its oldest part is worse than one that grows. In a service it would fill your memory. Use it for tests, and a recorder that writes to a database for the rest.

## Send timings to your tracing system

The record is for people who ask what happened. For latency and error rates, turn on the `tracing` feature. The crate then creates spans with the names of the OpenTelemetry conventions for generative AI:

| Span | One for each |
| --- | --- |
| `chat {model}` | Model round, with the model that answered and its tokens |
| `execute_tool {tool}` | Tool call, with the result `ok`, `error` or `denied` |
| `invoke_workflow {name}` | Block of work you wrap with `telemetry::workflow_span(name)` |

With a plain subscriber they print to your terminal. Connect `tracing-opentelemetry` in your application to send them to a collector. Spans carry no prompts, inputs or results.

## Next steps

* [Records and usage](../reference/record-fields.md)
* [Test and evaluate](evaluation.md)
* [Go to production](production.md)
