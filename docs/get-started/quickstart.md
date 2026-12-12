<!-- description: Run your first agentic program twice: once with a scripted reply and no model, then against a real one. -->
<!-- tags: polarstrike-agentic, Quickstart -->

# Quickstart

You will run the same program twice. The first time a scripted reply stands in for the model, so you need no key and no network. Then you swap one line for a real model. You need a project with the crate in it: see [Install](install.md).

## Run it without a model

A provider is anything that can answer a chat request. This one answers from a list, which is also how you test a run later.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;

/// Answers from a list, in order. It stands in for a model.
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

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"conclude","answer":"Air scatters blue light more than red."}"#,
    ]));
    let caller = Caller::new("quickstart-1");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You are a concise, accurate science tutor.")
    .ask("Why is the sky blue?")
    .await;

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("answer: {output}");
            println!("model rounds: {}", usage.model_rounds);
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
    println!("steps recorded: {}", recorder.len());
}
```

Run it with `cargo run`:

**Output**

```text
answer: Air scatters blue light more than red.
model rounds: 1
steps recorded: 1
```

The scripted reply is JSON because that is what the framework asks every model for. You never write that instruction yourself: the builder adds it to your own instructions.

## What you just wrote

| Part | What it is |
| --- | --- |
| `provider` | What answers the chat request: a hosted model, a local one, or a list |
| `Caller` | Who the run acts for. Tool permissions are checked against it. |
| `recorder` | Where the record of each step goes. `InMemoryRecorder` keeps it in memory, which suits tests. |
| `AgenticBuilder::text` | A run whose conclusion is text |
| `RunOutcome` | How the run ended: `Finished` with a checked answer, `Stopped` at a limit, or `Failed` outside the model's control |

There is no default for the caller or the recorder. Leaving either out is a compile error, so a run can never act without saying for whom, or without a record.

## Run it against a real model

Change the provider and the model name. Everything else stays.

<!-- tabs -->
<!-- tab: Ollama, local -->
**Ollama, local**

Install [Ollama](https://ollama.com), then download a model with `ollama pull llama3.2`.

```rust,ignore
let provider = known::ollama();
let params = ChatParams::new("llama3.2");
```
<!-- /tab -->

<!-- tab: OpenAI -->
**OpenAI**

```rust,ignore
let key = std::env::var("OPENAI_API_KEY").expect("OPENAI_API_KEY is set");
let provider = known::openai(key);
let params = ChatParams::new("gpt-4o-mini");
```
<!-- /tab -->

<!-- tab: Anthropic -->
**Anthropic**

```rust,ignore
let key = std::env::var("ANTHROPIC_API_KEY").expect("ANTHROPIC_API_KEY is set");
let provider = AnthropicNative::new("https://api.anthropic.com", key);
let params = ChatParams::new("claude-sonnet-5-5");
```
<!-- /tab -->

<!-- tab: Google Gemini -->
**Google Gemini**

```rust,ignore
let key = std::env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY is set");
let provider = GeminiNative::new(key);
let params = ChatParams::new("gemini-2.5-flash");
```
<!-- /tab -->
<!-- /tabs -->

Pass `params` where the sample had `ChatParams::new("demo-model")` and run it again. [Connect a model](../models/providers.md) covers the other providers and your own HTTP client.

> [!WARNING]
> Keep keys out of your source. Read them from the environment or your secret store when the program starts, and pass the value in.

## Next steps

* [Add a tool](add-a-tool.md)
* [Return a typed conclusion](typed-conclusions.md)
* [How a run works](../concepts/how-a-run-works.md)
