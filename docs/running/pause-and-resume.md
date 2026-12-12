<!-- description: Save a run as JSON, continue it in another process with its budget intact, and cancel one without losing the reason. -->
<!-- tags: polarstrike-agentic, Checkpoints -->

# Pause, resume and cancel

A session is data, so you can write it down. That lets a run survive a deployment, move to another machine or wait for something slow. It also lets you stop a run and still be able to say who stopped it.

## Save a session

`checkpoint()` returns everything that happened so far: the messages, the counters, the time and money spent, and any steps not yet recorded.

```rust,ignore
let checkpoint = session.checkpoint();
let saved = serde_json::to_string(&checkpoint)?;
store.write("ticket-7", &saved).await?;
```

You can take a checkpoint at any point between turns. It does not contain your tools, limits or instructions for validating a conclusion. Those are code, and you supply them again when you continue.

## Continue it

```rust,ignore
let saved = store.read("ticket-7").await?;
let checkpoint: SessionCheckpoint = serde_json::from_str(&saved)?;

let registry = ToolRegistry::new().register(order_status);
let protocol = JsonProtocol::for_registry(TextAnswer::new(), &registry);
let mut session = AgenticSession::resume(
    SessionConfig::new(protocol).with_bounds(Bounds::default()),
    checkpoint,
);

let runner = Runner::new(
    &provider,
    &registry,
    params,
    RunContext::new(&caller, &recorder),
);
let outcome = runner.run(&mut session).await;
```

If you build runs with `AgenticBuilder`, call `.resume(checkpoint)` in place of `.ask(...)`.

## What carries over

| Carries over | You supply again |
| --- | --- |
| The conversation | Tools |
| Rounds, tool calls and repairs used | Limits |
| Tokens, cost and time spent | The provider and its options |
| The tool the run was waiting for | What a valid conclusion is |
| Steps not yet recorded | The caller and the recorder |

A budget is never refilled by a pause. A run that had used 100 of its 120 seconds has 20 left, however long it waited. If the limits you supply are already used up, the run stops at once with the reason.

Use the same run id when you continue, so the records belong together and a [repeated action](../security/permissions-and-effects.md#what-counts-as-a-repeat) is still recognized. If a tool with an effect may already have run, attach a [store that survives a restart](../security/permissions-and-effects.md#survive-a-restart).

## Treat a checkpoint like code

Whoever can write a checkpoint can rewrite what the run believes. They could reset the counters or put words into the conversation. They cannot give themselves permissions, remove the fence or raise a limit, because those come from your code and not from the checkpoint.

Store checkpoints where only your service can write. If they travel through someone else's hands, sign them and check the signature before you continue.

If you write down the steps yourself, drain them before you take the checkpoint. Otherwise they are in both places and end up in the record twice.

## Cancel a run

Dropping a run's future stops it. Nothing continues in the background. What is missing is the reason: a record that just ends looks the same as a crash. Keep the session, so you can write the reason down.

**Stop when someone asks**

```rust,ignore
let (mut session, parts) =
    AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
        .instructions("You summarize support tickets.")
        .assemble(vec![Message::user("Summarize ticket 104.")])
        .expect("the run is set up correctly");
let runner = parts.runner();

let finished = tokio::select! {
    outcome = runner.run(&mut session) => Some(outcome),
    () = stop_requested() => None,
};

if finished.is_none() {
    session.stop_now(StopReason::Cancelled);
    for step in session.drain_steps() {
        recorder.record(&step).await?;
    }
}
```

`assemble` gives you the session and the runner instead of driving them. `stop_requested()` is yours: a button, a channel or a shutdown signal.

`StopReason::Cancelled` is not a budget, so `is_budget()` returns false. Nobody is asked to raise a limit because a person pressed stop.

> [!NOTE]
> A call that was dropped may still have been billed by the provider. The record says the call was abandoned. Compare your spending with the provider's invoice, not with the record alone.

## Next steps

* [Ask a person before an action](../tools/approvals.md)
* [Run inference somewhere else](split-execution.md)
* [Keep a record of every step](../operate/records.md)
