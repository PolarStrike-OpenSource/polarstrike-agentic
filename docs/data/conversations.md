<!-- description: Carry a conversation from one question to the next, keep it within the model's window, and limit what it costs. -->
<!-- tags: polarstrike-agentic, Conversations -->

# Hold a conversation

A conversation is a list of messages that you own. Each question is one run: add the question, run, and keep the messages the session ends with. There is no hidden history to look up or clear.

## Carry the messages forward

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"conclude","answer":"Hello Freyja, what can I do for you?"}"#,
        r#"{"action":"conclude","answer":"Your name is Freyja."}"#,
    ]));
    let caller = Caller::new("chat-1");
    let recorder = InMemoryRecorder::new();
    let registry = ToolRegistry::new();

    let contract = JsonProtocol::new(TextAnswer::new()).instructions(&registry.catalog());
    let mut messages = vec![Message::system(format!("You are a helpful assistant.\n{contract}"))];

    for question in ["Hello, I am Freyja.", "What is my name?"] {
        messages.push(Message::user(question));

        let mut session = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
            messages,
        );
        let runner = Runner::new(
            &provider,
            &registry,
            ChatParams::new("demo-model"),
            RunContext::new(&caller, &recorder),
        );
        let outcome = runner.run(&mut session).await;
        println!("you: {question}");
        println!("bot: {}", outcome.output().map_or("(no answer)", String::as_str));

        // Keep exactly what the session holds, tool results and all.
        messages = session.messages().to_vec();
    }
    println!("messages kept: {}", messages.len());
}

struct Scripted(Mutex<Vec<&'static str>>);

#[provider_async_trait]
impl Provider for Scripted {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self.0.lock().expect("the list is only read here");
        if replies.is_empty() {
            return Err(ProviderError::Transport("no reply left".into()));
        }
        Ok(ChatReply::new(replies.remove(0)).with_usage(40, 20))
    }
}
```

**Output**

```text
you: Hello, I am Freyja.
bot: Hello Freyja, what can I do for you?
you: What is my name?
bot: Your name is Freyja.
messages kept: 5
```

`Message` is plain serde data. Store the list with the conversation in your database and load it for the next question.

> [!NOTE]
> Keep the messages as they are. If you replace the model's JSON replies with the plain answers, the model sees examples of a format the run does not accept and starts to copy them.

## Keep it within the window

Every question sends the whole conversation, and a model only reads so much. A context strategy shortens the list before each call:

```rust,ignore
use polarstrike_agentic::context::TranscriptWindow;

let window = TranscriptWindow::default()
    .with_char_budget(60_000)
    .with_keep_recent(8);

let runner = Runner::new(
    &provider,
    &registry,
    params,
    RunContext::new(&caller, &recorder),
)
.with_context_strategy(&window);
```

| Strategy | What it removes | Use it for |
| --- | --- | --- |
| `TranscriptWindow` | Whole messages from the middle. The first two and the most recent stay. | Conversations |
| `EvidenceCompactor` | The text of old tool results. Your instructions and the model's own turns stay. | One long run with many tools |

The default budgets and how many recent messages stay are in the [API reference](../reference/api/context-window.md).

Both leave a marker where something was removed, so the model knows. If even that does not bring the list under its budget, a [streamed run](../running/streaming.md) reports `ContextOverBudget`.

`estimate_tokens(text)` gives a rough token count for planning. The real count comes back with each reply.

If you changed the fence of your tool results, create the compactor from it with `EvidenceCompactor::for_fence(&fence)`. With the wrong fence it recognizes nothing and removes nothing. The run writes a note about that into the record.

Neither strategy asks a model for a summary. A summary of untrusted text is text without a fence, and the model would trust it.

## Limit the whole conversation

[Bounds](../concepts/budgets.md) limit one run, so each question starts with a fresh budget. To limit the conversation, add up `outcome.usage()` yourself, or use a [spend ledger](../running/spending.md#set-a-limit-across-runs) keyed by the conversation.

## Next steps

* [Give a run memory](memory.md)
* [Stream a run](../running/streaming.md)
* [Control spending](../running/spending.md)
