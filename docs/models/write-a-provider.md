<!-- description: Connect a model or a gateway that the framework does not know, in one function. -->
<!-- tags: polarstrike-agentic, Providers -->

# Write your own provider

If your model speaks the OpenAI format, you do not need this page: `OpenAiCompat::new` with its address is enough. Write a provider when the format is different, or when the model runs inside your own program.

## Start with one function

Only `chat` is required. It receives the options and the conversation, and returns one reply.

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;

/// A "model" that lives in this program. Yours would call a gateway here.
struct Gateway;

#[provider_async_trait]
impl Provider for Gateway {
    fn id(&self) -> &str {
        "gateway"
    }

    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let question = messages.last().map_or("", |message| message.content.as_str());
        let text = format!(r#"{{"action":"conclude","answer":"You asked: {question}"}}"#);

        Ok(ChatReply::new(text)
            .with_usage(120, 34)
            .served_by(self.id(), &params.model))
    }
}

#[tokio::main]
async fn main() {
    let caller = Caller::new("question-1");
    let recorder = InMemoryRecorder::new();
    let outcome = AgenticBuilder::text(
        &Gateway,
        ChatParams::new("in-house-1"),
        RunContext::new(&caller, &recorder),
    )
    .ask("Is the office open?")
    .await;

    println!("{}", outcome.output().map_or("no answer", String::as_str));
    for served in outcome.attributions() {
        println!("served by {} | {}", served.provider, served.model);
    }
}
```

**Output**

```text
You asked: Is the office open?
served by gateway | in-house-1
```

## What a good provider does

| Rule | Why |
| --- | --- |
| Return the text exactly as the model wrote it | The framework checks and repairs replies. A change of yours can hide what went wrong. |
| Report the token counts, or zero if there are none | [Limits](../concepts/budgets.md) on tokens and cost depend on them |
| Name the model that really answered | A gateway may have used another one than you asked for. [Records](../operate/records.md) show what really happened. |
| Keep the key in a [`SecretString`](../security/protect-your-keys.md) | It then cannot be printed by accident |
| Clean errors with `scrub` before you return them | Some gateways repeat the key in an error |
| Leave prompts alone | A provider only carries text. Instructions belong to the run. |

## Choose the right error

[Retries and fallbacks](resilience.md) decide by the kind of error, so it matters which one you return.

| What happened | Return |
| --- | --- |
| The gateway could not be reached, or took too long | `ProviderError::Transport` |
| It answered with an error status | `ProviderError::Status` |
| It said "too many requests" | `ProviderError::RateLimited`, with the waiting time if it gave one |
| It answered with something you cannot read | `ProviderError::Malformed` |
| It declined to answer and said why | `ProviderError::NoContent` |
| You cannot send what was asked, such as a picture | `ProviderError::UnsupportedInput` |

## Add more when you need it

These have a default, so your provider works without them.

| Function | Without it | Write it when |
| --- | --- | --- |
| `id` | Records say `unknown` | Always. It is one line. |
| `chat_streamed` | A streamed answer arrives in one piece | Your model can send text as it is written |
| `list_models` | The list is empty | Your gateway has a list |
| `native_tool_names` | A run with [native function calling](providers.md#use-native-function-calling) is refused | You send the tools in your own format |

A provider you wrote works with every wrapper: retries, fallbacks, rate limits and caches.

## Next steps

* [Survive outages](resilience.md)
* [Connect a model](providers.md)
* [Providers in the API reference](../reference/api/providers.md)
