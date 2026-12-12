<!-- description: Stop a run before a tool changes something, keep it as data while a person decides, and continue after the decision. -->
<!-- tags: polarstrike-agentic, Approvals -->

# Ask a person before an action

Some actions should wait for a person. You can stop a run at the moment the model asks for one. Nothing has happened yet, the run becomes plain data, and it continues when the decision is made, minutes or days later.

## Suspend the run and continue it

`ask_gated` calls your closure before each tool. Return `Suspend` to stop there.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct RefundInput {
    order_id: String,
}

/// One definition of the run, used before and after the decision.
fn support<'a>(
    provider: &'a dyn Provider,
    caller: &'a Caller,
    recorder: &'a InMemoryRecorder,
) -> AgenticBuilder<'a, TextAnswer> {
    let refund = TypedTool::from_handler(
        "refund_order",
        "refund_order {\"order_id\": \"<id>\"} refunds the order in full",
        |input: RefundInput, _invocation| async move {
            println!("refunding {}", input.order_id);
            Ok(json!({ "refunded": input.order_id }))
        },
    )
    .effectful();

    AgenticBuilder::text(
        provider,
        ChatParams::new("demo-model"),
        RunContext::new(caller, recorder),
    )
    .instructions("You handle refund requests.")
    .registry(ToolRegistry::new().allow_effectful().register(refund))
}

#[tokio::main]
async fn main() {
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"refund_order","input":{"order_id":"A-1003"}}"#,
        r#"{"action":"conclude","answer":"Order A-1003 has been refunded."}"#,
    ]));
    let caller = Caller::new("ticket-7");
    let recorder = InMemoryRecorder::new();

    let run = support(&provider, &caller, &recorder)
        .ask_gated("Please refund order A-1003.", &mut |tool, _input| match tool {
            "refund_order" => ToolGate::Suspend,
            _ => ToolGate::Execute,
        })
        .await;

    let GatedBuilderRun::Suspended { tool, input, session, .. } = run else {
        println!("no approval was needed");
        return;
    };
    println!("waiting for approval: {tool} {input}");

    // Store this with the request. Nothing else has to survive.
    let saved = serde_json::to_string(&session.checkpoint()).expect("plain data");

    // Later, perhaps in another process, after a person has said yes.
    let checkpoint: SessionCheckpoint = serde_json::from_str(&saved).expect("the same data");
    let outcome = support(&provider, &caller, &recorder).resume(checkpoint).await;
    println!("{}", outcome.output().map_or("no answer", String::as_str));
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
waiting for approval: refund_order {"order_id":"A-1003"}
refunding A-1003
Order A-1003 has been refunded.
```

Show the person `tool` and `input`, which is exactly what will run. When the model asks for several tools at once and you suspend one, none of them runs.

Build the run in one function and call it both times. The checkpoint holds the conversation and the budget, not your tools or limits, so the second half has to be configured like the first.

## Continue with another approval

`resume` runs every later tool without asking. If the run may need a second approval, continue with `resume_gated` and the same closure.

## Decline the action

A refusal is also an answer the model can work with. Continue the session by hand and feed the decision in place of the result:

```rust,ignore
let protocol = JsonProtocol::for_registry(TextAnswer::new(), &registry);
let mut session = AgenticSession::resume(SessionConfig::new(protocol), checkpoint);

session.feed_tool_result(
    json!({ "declined": "A person reviewed this refund and said no. Explain the policy." }),
    None,
)?;

let runner = Runner::new(
    &provider,
    &registry,
    params,
    RunContext::new(&caller, &recorder),
);
let outcome = runner.run(&mut session).await;
```

The model reads the refusal and concludes, for example with a reply that explains the 30 day window. This works when one tool is waiting. For a batch, feed one result per call with `feed_tool_results`, in the order of `checkpoint.pending_tools()`.

## What the record shows

When a run stops for a decision, it writes a note with the name of the tool. A reader can see that the run waited, and for what. The decision itself is not in there, because it is made in your application. Store who decided, when and why next to the checkpoint.

Before you continue, `resume` checks one thing: that the tool the run waits for still exists. If you removed it in the meantime, you get an error that names it. Everything else, such as limits and instructions, you have to keep the same yourself. That is why one function should build the run in both places.

## Choose where the gate sits

| The decision to act is made by | Use |
| --- | --- |
| The model, inside a run | `ask_gated` or `run_gated`, as on this page |
| Your workflow, between fixed steps | [`interrupt_before`](../workflows/wait-for-a-person.md) on the step |

A gate is a question to a person. [Permissions](../security/permissions-and-effects.md) are a rule. Use both: the gate does not replace the check that the caller may do this at all.

## Protect an approval queue

Anyone who can change a stored checkpoint can change what the run believes. Store checkpoints where only your service can write, and record who approved what.

## Next steps

* [Pause, resume and cancel](../running/pause-and-resume.md)
* [Control what a tool may do](../security/permissions-and-effects.md)
* [Build a workflow](../workflows/build-a-workflow.md)
