<!-- description: Turn one piece of free text into one typed value, with a limited number of repairs and an honest error. -->
<!-- tags: polarstrike-agentic, Extraction -->

# Extract structured data

Use an `Extractor` when you have a text and want a struct, and no tools are involved. It asks the model for JSON, reads it into your type and lets the model correct itself when the shape is wrong.

## Extract a value

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Priority {
    Low,
    High,
}

#[derive(Debug, Deserialize)]
struct Ticket {
    priority: Priority,
    order_id: String,
    summary: String,
}

const INSTRUCTIONS: &str = "Extract one ticket. Fields: \"priority\" (low or high), \
    \"order_id\" (as written), \"summary\" (one sentence).";

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        // `urgent` is not a priority, so the extractor asks again.
        r#"{"priority":"urgent","order_id":"A-1003","summary":"The item arrived broken."}"#,
        r#"{"priority":"high","order_id":"A-1003","summary":"The item arrived broken."}"#,
    ]));
    let email = "Hello, my order A-1003 came today and the lamp is broken. Please help soon!";

    let extractor = Extractor::new(&provider, ChatParams::new("demo-model"));
    match extractor.extract::<Ticket>(INSTRUCTIONS, email).await {
        Ok((ticket, report)) => {
            println!("{:?} | {} | {}", ticket.priority, ticket.order_id, ticket.summary);
            println!("model rounds: {}", report.usage.model_rounds);
        }
        Err(ExtractError::Invalid { attempts, last_error }) => {
            println!("no ticket after {attempts} attempts: {last_error}");
        }
        Err(error) => println!("could not reach the model: {error}"),
    }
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
        Ok(ChatReply::new(replies.remove(0)).with_usage(180, 40))
    }
}
```

**Output**

```text
High | A-1003 | The item arrived broken.
model rounds: 2
```

## Let the type do the checking

An enum is better than a string when there is a fixed list of values. A value outside the list fails in the extractor, where the model can fix it, and not in your database.

The instructions are yours and the model follows them. The text is treated as untrusted and fenced, so a sentence in it that tells the model what to answer is read as part of the email.

## Limit the repairs

Two repairs are allowed. Change that with `.with_max_repairs(1)`. When they run out you get `ExtractError::Invalid` with the last reason, so the text can go to a person. You never get a partly filled value.

## Notice an attempt to break out

`report.fence_markers_neutralized` counts how often the text contained the framework's own boundary markers. Ordinary text never does. A number above zero means someone tried to make their text look like yours, and is worth an alert even though it did not work.

## Extract from a long document

Split it first. The pieces overlap, so a sentence on a boundary appears whole in one of them:

```rust,ignore
for piece in chunk_text(&document, 4_000, 200) {
    let (ticket, _report) = extractor.extract::<Ticket>(INSTRUCTIONS, &piece).await?;
    println!("{}", ticket.summary);
}
```

Sizes are in characters, and words stay whole where possible.

## Next steps

* [Return a typed conclusion](../get-started/typed-conclusions.md)
* [Answer from your documents](retrieval.md)
* [Protect a run from hostile content](../security/hostile-content.md)
