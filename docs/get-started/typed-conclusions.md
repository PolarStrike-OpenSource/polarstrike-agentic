<!-- description: Define what a valid answer is, so a run ends with a value your code can use and never with a guess. -->
<!-- tags: polarstrike-agentic, Conclusions -->

# Return a typed conclusion

A text answer suits a person. Code needs a value it can rely on: a decision from a fixed list, a number in range, a field that is always there. You describe that value once with a `FinishSpec`, and the run cannot finish without it.

## Describe the conclusion

A `FinishSpec` has two halves. `contract` is the text the model is shown. `validate` is the check the reply has to pass.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde_json::Value;

#[derive(Debug)]
enum Decision {
    Refund,
    Refuse,
}

#[derive(Debug)]
struct Ruling {
    decision: Decision,
    reason: String,
}

struct RulingSpec;

impl FinishSpec for RulingSpec {
    type Output = Ruling;

    fn contract(&self) -> String {
        r#""decision":"refund|refuse","reason":"<one sentence>""#.into()
    }

    fn validate(&self, value: &Value) -> Result<Ruling, String> {
        let decision = match value.get("decision").and_then(Value::as_str) {
            Some("refund") => Decision::Refund,
            Some("refuse") => Decision::Refuse,
            _ => return Err("`decision` must be refund or refuse".into()),
        };
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.trim().is_empty())
            .ok_or("`reason` must be a sentence")?;
        Ok(Ruling {
            decision,
            reason: reason.to_string(),
        })
    }
}

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        // Not one of the two decisions, so the run asks again.
        r#"{"action":"conclude","decision":"maybe","reason":"It depends."}"#,
        r#"{"action":"conclude","decision":"refuse","reason":"The order arrived 41 days ago, outside the 30 day window."}"#,
    ]));
    let caller = Caller::new("ruling-1");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::new(
        &provider,
        ChatParams::new("demo-model"),
        RulingSpec,
        RunContext::new(&caller, &recorder),
    )
    .instructions("You rule on refunds. An order can be refunded within 30 days of delivery.")
    .ask("Order A-1002 arrived 41 days ago. The customer wants a refund.")
    .await;

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("{:?}: {}", output.decision, output.reason);
            println!("model rounds: {}", usage.model_rounds);
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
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
        Ok(ChatReply::new(replies.remove(0)).with_usage(40, 20))
    }
}
```

**Output**

```text
Refuse: The order arrived 41 days ago, outside the 30 day window.
model rounds: 2
```

The first reply used a decision you never offered, so it was not accepted. The run asked again, and the second reply passed.

## When the model never gets it right

Repairs are limited, two by default. After that the run ends as `Stopped` with `StopReason::RepairsExhausted`. You choose what happens next: a default, a queue for a person, another model. `Finished` only ever carries a value that `validate` returned.

A value in the right shape can still be wrong. `validate` sees that a decision is one of two words, not that it is the fair one. For that you need [evaluation](../operate/evaluation.md) and, where it matters, a person.

## Write good rejection reasons

Name the part of the contract that was missed, in words the model can act on: `` `confidence` must be between 0.0 and 1.0 ``.

The runner does not send the reason. It tells the model that the reply did not fit and to send one JSON object in the agreed form. So write a contract that says everything the check looks for. If you [drive the loop yourself](../running/drive-the-loop.md#ask-for-a-better-repair), you can send the reason too.

> [!WARNING]
> Never put the model's own value into the reason. A driver can pass the reason back to the model as a trusted instruction, and the model's reply may repeat text that an outsider wrote.

## Let the provider enforce the shape

With [native function calling](../models/providers.md#use-native-function-calling), a provider can hold the model to a JSON schema, so fewer replies need a repair. Add the schema to your spec:

```rust,ignore
struct Verdict;

impl FinishSpec for Verdict {
    type Output = bool;

    fn contract(&self) -> String {
        r#""approved":true|false"#.into()
    }

    fn validate(&self, value: &Value) -> Result<bool, String> {
        value
            .get("approved")
            .and_then(Value::as_bool)
            .ok_or_else(|| "`approved` must be true or false".into())
    }

    fn schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": { "approved": { "type": "boolean" } },
            "required": ["approved"]
        }))
    }
}
```

`validate` still runs on every conclusion. The schema saves repairs, and it replaces nothing.

## Return plain text with a typed check

`AgenticBuilder::text` already uses a spec, `TextAnswer`, which accepts any answer that is not empty. If you only need to turn one piece of text into one struct, with no tools, use [Extract structured data](../data/extraction.md).

## Next steps

* [How a run works](../concepts/how-a-run-works.md)
* [Reply protocol](../reference/protocol.md)
* [Extract structured data](../data/extraction.md)
