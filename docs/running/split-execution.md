<!-- description: Keep prompts, tools and limits on one machine while another one, such as a GPU host without internet, only runs the model. -->
<!-- tags: polarstrike-agentic, Deployment -->

# Run inference somewhere else

Sometimes the model runs on a machine that should not hold your tools, keys or rules: a GPU host in a closed network, or a worker at a customer's site. Because a session makes no calls itself, you can keep it where the authority is and send only the conversation to the worker.

## What each side holds

| The authority | The worker |
| --- | --- |
| The session, its limits and its state | The model |
| Tools and permissions | Nothing about tools |
| The check of the conclusion | No decisions |
| The record | No record |

A worker that is taken over can send a bad reply. The reply still has to name a tool you allow, pass your permissions and fit your conclusion.

## Drive the session by hand

**src/main.rs, on the authority**

```rust
use polarstrike_agentic::prelude::*;

fn main() -> Result<(), SessionError> {
    let protocol = JsonProtocol::new(TextAnswer::new());
    let system = format!("You answer in one word.\n{}", protocol.instructions(""));
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol),
        vec![
            Message::system(system),
            Message::user("What is the capital of France?"),
        ],
    );

    let mut turn = session.start();
    loop {
        turn = match turn {
            Turn::CallModel => {
                // Send `session.messages()` to the worker and wait for its reply.
                let reply = ask_worker(session.messages());
                session.feed_model_reply(ModelReply::new(&reply, 52, 9))?
            }
            Turn::RunTools { .. } => unreachable!("this run has no tools"),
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

/// Your HTTP call or job queue goes here.
fn ask_worker(_messages: &[Message]) -> String {
    r#"{"action":"conclude","answer":"Paris"}"#.to_string()
}
```

**Output**

```text
Paris
```

There is no async code in this program and no network in the crate. With `default-features = false` it is all you need on the authority's side.

## Answer one request at a time

A worker often calls you, not the other way around. Keep the session between requests as a [checkpoint](pause-and-resume.md):

```rust,ignore
// The worker posts the model's reply.
let checkpoint: SessionCheckpoint = store.load(&run_id)?;
let mut session = AgenticSession::resume(
    SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
    checkpoint,
);
let turn = session.feed_model_reply(ModelReply::new(&reply, prompt_tokens, completion_tokens))?;

store.save_steps(session.drain_steps())?;
store.save(&run_id, &session.checkpoint())?;

if let Turn::CallModel = turn {
    respond_with(session.messages());
}
```

## What you take over from the runner

* **Recording.** Call `drain_steps()` after each turn and store the steps before you act. They do not carry the caller, so add it yourself.
* **Running tools.** Use `registry.dispatch(...)`, which applies the [four checks](../security/permissions-and-effects.md). Feed the results back in the order of the calls, and name each one with `ToolOutcome::for_tool` so a mix-up is an error.
* **Token counts.** Pass the numbers the worker reports. Without them, the token ceiling has nothing to count.
* **Verifying the worker.** Authenticate it, and accept a reply only for the run it was asked about.

## If only the network is different

You do not need this pattern just to reach a model over an unusual connection. [Write a provider](../models/write-a-provider.md) and keep the runner.

## Next steps

* [How a run works](../concepts/how-a-run-works.md)
* [Pause, resume and cancel](pause-and-resume.md)
* [Feature flags](../reference/feature-flags.md)
