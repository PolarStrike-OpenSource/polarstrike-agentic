<!-- description: What to check when a run stops early, a tool does not run, or a provider does not answer. -->
<!-- tags: polarstrike-agentic, Troubleshooting -->

# Fix common problems

Start with the record. It shows what the model asked for and what it got back, and usually answers the question:

```rust,ignore
for step in recorder.steps() {
    println!("{} {} {}", step.seq, step.title, step.note.unwrap_or_default());
}
```

## The run stops with "protocol repairs exhausted"

The model could not produce a valid reply.

* Print `session.messages()`, or stream the run and print `TokenDelta`, to see what it wrote.
* If it wrote prose, the instructions are missing. They come from `AgenticBuilder`, or from `protocol.instructions(&registry.catalog())` when you assemble the session yourself.
* If your check rejected it, make the contract more specific. The model reads the contract, not the reason from your check.
* Try [native function calling](../models/providers.md#use-native-function-calling), or a larger model. Very small models often fail at strict JSON.

## The run stops with "model rounds exhausted"

The model kept calling tools and never concluded.

* Look for the same tool with nearly the same input. The result may not contain what the model is looking for.
* Check whether results are cut. Raise `with_tool_result_cap_bytes`, or return less.
* Raise `with_max_model_rounds` if the task needs more steps.

## The run stops with "wall clock exceeded"

A local model can need most of the 120 seconds just to load. Raise `with_wall_clock`, or load the model first. Retries and waiting for a rate limit also count.

## The run stops with "token budget exhausted"

The conversation is sent again with every round, so tokens grow faster than the text does.

* Return less from your tools. One long result is paid for in every round after it.
* Shorten the conversation with a [context strategy](../data/conversations.md#keep-it-within-the-window).
* Raise `with_max_total_tokens` if the task really needs it.

## The run fails before the first call

The outcome is `Failed` with `RunError::Misconfigured`, and the message says what does not fit. The usual case is [native function calling](../models/providers.md#use-native-function-calling) set up on one side only: the run uses it, and the provider was not given the tools, or not the same ones.

## A workflow ends as finished with an empty result

A step stopped at a limit, and its closure turned that into an ordinary update. [Give a failed run its place](../workflows/handle-failures.md#give-a-failed-run-its-place) shows how to make it visible.

## A step of a workflow is never reached

`build()` returns `UnreachableNode`. A second `.edge` from the same step replaced the first. Use `.fan_out` to start several steps.

## A tool never runs

Look at the `Invoke` step. Its result contains the refusal.

| Refusal | What to do |
| --- | --- |
| The tool is unknown | Register it, and check the spelling |
| Effects are not allowed | Add `.allow_effectful()` to the registry |
| Permissions are missing | Give them to the `Caller`, if this caller should have them |
| It cannot be repeated | The same call already ran. Use a new run id for a new run. |

If there is no `Invoke` step, the model never asked. Describe in the tool's line what it returns, and tell the model in the instructions when to use it.

## A tool with an effect runs twice

* It was registered without `.effectful()`, or with the one-line `.typed_tool(...)`, which is always read-only.
* The run continued in a new process without a [shared store](../security/permissions-and-effects.md#survive-a-restart).
* The input was different each time. Only an identical call is a repeat. Use a key from your own data to recognize the rest.

## The first effect of every new run is refused

The registry tracks as many runs as it can. Call `forget_run` when a run is over. See [Retire runs in a long-lived service](../security/permissions-and-effects.md#retire-runs-in-a-long-lived-service).

## The cost is always zero

No prices are declared. See [Set a ceiling on cost](../concepts/budgets.md#set-a-ceiling-on-cost).

## The provider returns an error

| Error | What to do |
| --- | --- |
| It mentions a TLS crypto provider | You turned off default features. Add `tls-ring`, or [install your own provider](../get-started/install.md#use-your-own-tls-provider) at startup. |
| Status 401 or 403 | The key is wrong, or may not use this model |
| Status 404 | The address needs its version path, such as `/v1`, or the model name does not exist there |
| Status 400 about the temperature | Use `without_temperature()` |
| No connection to `localhost` | Start Ollama, LM Studio or vLLM, and load the model |

## Old evidence is not removed although the conversation is long

`EvidenceCompactor` looks for the fence of your tool results. If you changed the fence, create it with `EvidenceCompactor::for_fence(&fence)`. The record has a note when it recognized nothing.

In a chat there may be no tool results to remove. Use `TranscriptWindow` there.

## A run fails with a recorder error

Your recorder returned an error, and the run stopped because it could not keep a record. Repair the store. The steps before that point are in it.

## A future cannot be sent between threads

`tokio::spawn` needs a future that can move between threads. Own the provider, caller and recorder inside the spawned task, or share them through `Arc`:

```rust,ignore
let provider = Arc::new(known::ollama());
tokio::spawn(async move {
    let caller = Caller::new("question-1");
    let recorder = InMemoryRecorder::new();
    let outcome = AgenticBuilder::text(
        provider.as_ref(),
        ChatParams::new("llama3.2"),
        RunContext::new(&caller, &recorder),
    )
    .ask("Why is the sky blue?")
    .await;
    println!("{}", outcome.output().map_or("no answer", String::as_str));
});
```

## Still stuck?

[Ask in the repository](contributing.md), with the version of the crate, the provider and the steps of the run. Remove personal data and keys first.

## Next steps

* [Outcomes, events and errors](../reference/outcomes.md)
* [Limits and prices](../reference/api/limits-and-prices.md)
* [Get help and contribute](contributing.md)
