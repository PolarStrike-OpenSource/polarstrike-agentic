<!-- description: Run a session turn by turn with your own code, and know which duties you take over from the runner when you do. -->
<!-- tags: polarstrike-agentic, Sessions -->

# Drive the loop yourself

`AgenticBuilder` and `Runner` cover most applications. Sometimes you need to stand between two turns: to save progress after each one, to choose another model halfway, or to fit the run into a job system you already have. Then you hold the session and move it forward yourself.

## Choose how much you take over

| You want to | Use | You write |
| --- | --- | --- |
| Ask and get an answer | `AgenticBuilder::ask` | Nothing more |
| Keep the session while the runner works | `AgenticBuilder::assemble` | The call to the runner |
| Set up every part, but not the loop | `AgenticSession` with a `Runner` | The setup |
| Decide what happens at every turn | `AgenticSession` alone | The loop |

Take the first one that fits. The limits, the fence and the check of the conclusion are in the session, so you keep them in every row.

## Assemble the parts by hand

This is what the builder does for you:

**The same run as with the builder**

```rust,ignore
let registry = ToolRegistry::new().register(order_status);
let protocol = JsonProtocol::for_registry(TextAnswer::new(), &registry);
let system = format!(
    "You answer questions about orders.\n{}",
    protocol.instructions(&registry.catalog())
);

let mut session = AgenticSession::new(
    SessionConfig::new(protocol).with_bounds(Bounds::default()),
    vec![
        Message::system(system),
        Message::user("Where is my order A-1001?"),
    ],
);
let runner = Runner::new(
    &provider,
    &registry,
    params,
    RunContext::new(&caller, &recorder),
);
let outcome = runner.run(&mut session).await;
```

`session.messages()` is the whole conversation as plain data. You can read it at any point.

## Write the loop

The session gives you a `Turn` and you do what it says. There are only four, and the compiler makes you handle all of them.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct OrderQuery {
    order_id: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"order_status","input":{"order_id":"A-1001"}}"#,
        r#"{"action":"conclude","answer":"Order A-1001 arrives Thursday."}"#,
    ]));
    let params = ChatParams::new("demo-model");
    let caller = Caller::new("loop-1");
    let registry = ToolRegistry::new().register(TypedTool::from_handler(
        "order_status",
        "order_status {\"order_id\": \"<id>\"} returns where the order is",
        |query: OrderQuery, _invocation| async move {
            Ok(json!({ "order_id": query.order_id, "arrives": "Thursday" }))
        },
    ));

    let protocol = JsonProtocol::for_registry(TextAnswer::new(), &registry);
    let system = format!(
        "You answer questions about orders.\n{}",
        protocol.instructions(&registry.catalog())
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol),
        vec![
            Message::system(system),
            Message::user("Where is my order A-1001?"),
        ],
    );

    let mut turn = session.start();
    loop {
        // Store what has happened before anything else happens.
        for step in session.drain_steps() {
            println!("{} {}", step.seq, step.title);
        }
        turn = match turn {
            Turn::CallModel => {
                let call = provider.chat(&params, session.messages());
                match tokio::time::timeout(session.remaining_wall_clock(), call).await {
                    Ok(reply) => session.feed_model_reply(ModelReply::from(&reply?))?,
                    // Say why the call was given up, so the record says it too.
                    Err(_) => session.stop_now(StopReason::WallClockExceeded),
                }
            }
            Turn::RunTools { calls } => {
                let mut results = Vec::new();
                for call in &calls {
                    let result = match registry.dispatch(&call.tool, &call.input, &caller).await {
                        Ok(value) => value,
                        // An error is information for the model, not the end of the run.
                        Err(error) => json!({ "error": error.to_string() }),
                    };
                    results.push(ToolOutcome::new(result).for_tool(&call.tool));
                }
                session.feed_tool_results(results)?
            }
            Turn::Finished { output } => {
                println!("{output}");
                break;
            }
            Turn::Stopped { reason } => {
                println!("stopped: {reason}");
                break;
            }
        };
    }
    Ok(())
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
1 Tool: order_status
2 Finished
Order A-1001 arrives Thursday.
```

## What each turn asks of you

| Turn | What you do | What you give back |
| --- | --- | --- |
| `CallModel` | Send `session.messages()` to a model | The reply, with `feed_model_reply` |
| `RunTools` | Run the calls in the list | One result for each call, in the same order, with `feed_tool_results` |
| `Finished` | Use `output`, which passed your check | Nothing |
| `Stopped` | Read `reason` and decide what comes next | Nothing |

Feeding the wrong thing is an error, and the session stays as it was. Two of these errors are worth knowing:

* `ToolResultCount`: you returned fewer or more results than calls. If a call could not run, return an error object for it.
* `ToolResultMismatch`: a result names another tool than the call at its place. This happens when you collect results in the order they finished. Put them in the order of the calls and feed them again. Nothing was lost.

The second check needs the name, so always add `.for_tool(...)`.

## What you take over from the runner

| The runner did this | Now you do |
| --- | --- |
| Stored each step before going on | Call `drain_steps()` at every turn, and stop if storing fails |
| Added the caller and the time to each step | Add them yourself. A session does not know who it runs for. |
| Cancelled a call that ran out of time | Use `remaining_wall_clock()` as the timeout, and `stop_now` when it ends |
| Reported how long a model call took | Call `record_model_latency` |
| Shortened a long conversation | Call `session.compact_with(&strategy)` before a model call |
| Asked the spend ledger | Call `admit` before a model call and `settle` at the end |
| Ran all tools of one reply at the same time | Run them one after the other, or use `join_all` and keep the order of the results |
| Counted what a delegated run spent | Use `dispatch_reporting` and pass the usage on with `ToolOutcome::with_usage` |

If you do not need to change one of these, keep the runner.

## Write a note in the record

Your code knows things the session cannot see, such as a switch to another model because of a maintenance window. Write them down:

```rust,ignore
session.record_note("Maintenance", "Moved to the backup model at the request of operations.");
```

A note changes nothing about the run. It is stored with the source `driver`, so a reader can tell your notes from what the session saw itself.

## Ask for a better repair

When a reply does not fit, the session adds a request to try again. It names the tools that exist and asks for one JSON object. It does not say which part was wrong. You can send a more exact one:

```rust,ignore
let mut messages = session.messages().to_vec();
if session.protocol().parse(&last_reply).is_none() {
    // Replace the general request with one that names the problem.
    messages.pop();
    messages.push(Message::user(session.protocol().repair_prompt_for(&last_reply)));
}
let reply = provider.chat(&params, &messages).await?;
```

Do this only when the request to repair is the last message, right after a reply that failed. The text contains the reason from your own `validate`, and the model reads it as an instruction. Never put words of the model into that reason, because they may come from an outsider.

## Next steps

* [Run inference somewhere else](split-execution.md)
* [Pause, resume and cancel](pause-and-resume.md)
* [Sessions in the API reference](../reference/api/sessions.md)
