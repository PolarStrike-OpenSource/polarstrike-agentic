<!-- description: Show an answer while it is written and report each tool as it runs. -->
<!-- tags: polarstrike-agentic, Streaming -->

# Stream a run

A run with tools can take a while. Streaming tells you what is happening: which tool is running, and the answer as the model writes it. The run itself is the same, with the same checks and limits.

## Show the answer as it arrives

Use `ask_streamed` and pass a closure that receives each event.

```rust,ignore
use std::io::Write;

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .instructions("You answer questions about orders.")
    .tool(order_status)
    .ask_streamed("Where is my order A-1001?", &mut |event| match event {
        RunnerEvent::ToolStarted { tool } => println!("running {tool}"),
        RunnerEvent::AnswerDelta(text) => {
            print!("{text}");
            std::io::stdout().flush().ok();
        }
        _ => {}
    })
    .await;
```

`AnswerDelta` carries only the text meant for the reader. `TokenDelta` carries everything the model writes, JSON included, so use it for logs and not for people.

The other events, in the order they usually arrive:

| Event | What happened |
| --- | --- |
| `ModelRoundStarted` | The model was asked |
| `TokenDelta` | A raw piece of its reply |
| `AnswerDelta` | A piece of text for the reader |
| `ToolStarted`, `ToolFinished` | A tool began, a tool ended |
| `ContextOverBudget` | The conversation is still too long after it was shortened |
| `LedgerDenied` | A [ledger](spending.md#set-a-limit-across-runs) refused the next call, with its reason |
| `Finished`, `Stopped`, `Failed` | The run ended |

`RunnerEvent` can gain new variants in a later version. Keep the `_` arm.

## Wait for the outcome before you act

What you stream has not been checked yet. The check runs when the reply is complete, and a reply that fails it is repaired. Show the stream, then use `outcome` for anything that matters:

* `Finished`: replace the streamed text with `output`.
* `Stopped` or `Failed`: tell the person that the answer was not completed.

## Send events to a browser

The closure is called in order and cannot wait, so pass each event on through a channel:

```rust,ignore
let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<String>();

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .ask_streamed("Where is my order A-1001?", &mut |event| {
        if let RunnerEvent::AnswerDelta(text) = event {
            // A closed channel means the reader has left. The run still finishes.
            let _ = sender.send(text);
        }
    })
    .await;
```

Give `receiver` to your response: server-sent events, a WebSocket or a chunked body.

## Stream a typed conclusion

`AnswerDelta` needs to know which field holds the text for the reader. `TextAnswer` says it is `answer`. For your own [spec](../get-started/typed-conclusions.md), name the field:

```rust,ignore
impl FinishSpec for ReplySpec {
    type Output = Reply;

    fn contract(&self) -> String {
        r#""tone":"friendly|formal","reply":"<the message to send>""#.into()
    }

    fn validate(&self, value: &Value) -> Result<Reply, String> {
        serde_json::from_value(value.clone()).map_err(|_| "`tone` and `reply` are required".into())
    }

    fn streaming_field(&self) -> Option<&str> {
        Some("reply")
    }
}
```

Without it, the run streams its other events and no `AnswerDelta`.

## Stream with approvals or after a pause

A run with a gate does not stream. If you need both, [drive the loop](drive-the-loop.md) or show the steps from your recorder. To stream a run you continue, use `resume_streamed` in place of `resume`.

A provider that cannot stream sends its whole reply as one piece. Your code does not have to know.

## Next steps

* [Outcomes, events and errors](../reference/outcomes.md)
* [Hold a conversation](../data/conversations.md)
* [Pause, resume and cancel](pause-and-resume.md)
