<!-- description: Let the model call a function of yours, and see the call in the record of the run. -->
<!-- tags: polarstrike-agentic, Tools -->

# Add a tool

A tool is a function of yours that the model may ask for. The model names it and writes the input; your code runs it and returns JSON. This page adds one to the program from the [Quickstart](quickstart.md).

## Write the tool

The input is a type of yours. The framework turns the model's JSON into that type before your function runs, so a malformed request never reaches it.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;
use serde_json::json;

/// What the model has to send.
#[derive(Deserialize)]
struct OrderQuery {
    order_id: String,
}

#[tokio::main]
async fn main() {
    let order_status = TypedTool::new(
        "order_status",
        "order_status {\"order_id\": \"<id>\"} returns where the order is",
        json!({
            "type": "object",
            "properties": { "order_id": { "type": "string" } },
            "required": ["order_id"]
        }),
        |query: OrderQuery, _invocation| async move {
            // Your database or service call goes here.
            match query.order_id.as_str() {
                "A-1001" => Ok(json!({ "status": "in transit", "arrives": "Thursday" })),
                _ => Err(ToolError::invalid_input("there is no order with that id")),
            }
        },
    );

    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"order_status","input":{"order_id":"A-1001"}}"#,
        r#"{"action":"conclude","answer":"Order A-1001 is in transit and arrives Thursday."}"#,
    ]));
    let caller = Caller::new("support-1");
    let recorder = InMemoryRecorder::new();

    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You answer questions about orders. Look the order up before you answer.")
    .tool(order_status)
    .ask("Where is my order A-1001?")
    .await;

    if let Some(answer) = outcome.output() {
        println!("{answer}");
    }
    for step in recorder.steps() {
        println!("{} {:?} {}", step.seq, step.kind, step.title);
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
Order A-1001 is in transit and arrives Thursday.
1 Invoke Tool: order_status
2 Finish Finished
```

## What each part is for

| Part | Who reads it |
| --- | --- |
| The name, `order_status` | The model asks for the tool by this name. A name you did not register never runs. |
| The second argument | One line in the list of tools the model sees. Say what to send and what comes back. |
| The JSON schema | Models with native function calling receive it. With the `schema` feature you can [derive it from your type](../tools/tools.md#derive-the-schema). |
| The function | Your code. Its first argument is the typed input, its second says who the run acts for. |

## What happens when a call goes wrong

A tool error is information for the model, not the end of the run. If the model asks for an order that does not exist, it reads your message and can correct itself or tell the person. The same is true of an unknown tool name, a timeout and even a panic in your function.

> [!NOTE]
> Tools are read-only unless you say otherwise. Before you give a run a tool that changes something, such as a refund, read [Control what a tool may do](../security/permissions-and-effects.md).

## Next steps

* [Return a typed conclusion](typed-conclusions.md)
* [Build tools](../tools/tools.md)
* [Control what a tool may do](../security/permissions-and-effects.md)
