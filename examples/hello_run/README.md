# `hello_run`

The smallest possible run: a single text answer, **no `FinishSpec` to implement and no manual
prompt assembly.** This is the on-ramp.

```sh
cargo run --features "client" --example hello_run
```

OFFLINE, no network, no keys, no local models. The "model" is a scripted reply, exactly how
the loop is unit-tested. Against a real endpoint you swap the provider for `OpenAiCompat` /
`AnthropicNative` / `GeminiNative` and change nothing else.

---

## What this is for

You want a string back from a model, from inside a service that has to be able to say
afterwards what the run did. That is the whole shape of this example: ask a question, get a
validated answer, and leave a step record behind.

One precision, because it is the sort of thing that gets assumed: a `StepRecord` carries no
run id. Its fields are `seq`, `kind`, `tool`, `title`, `input`, `evidence`, `note`, `source`,
`duration`, `attribution` and `prompt_version` (`src/step.rs`), and `Recorder::record` is
handed only the step, never the `Caller`. The id you pass to `Caller::new` scopes idempotency
tracking, not the audit trail. Correlating records back to a run is your `Recorder`
implementation's job: it knows which run it was constructed for, and this crate leaves the
choice of how to stamp that to you.

It is also the shortest thing this crate can do, so it is the honest place to check whether
the API is agreeable before spending an afternoon on the rest. Eleven lines of `main`, and
two of them are the parts the crate refuses to default.

## What goes wrong without it

The two arguments you cannot omit are the point. From the source:

> Who the run acts for, and where its audit trail goes. Both are required, a run that
> cannot name its authority cannot check a tool permission, and one that cannot write its
> trail has no business acting.

`RunContext::new(&caller, &recorder)` is a constructor argument rather than a builder step
precisely so that forgetting it is a compile error (`src/runner.rs` module docs). Where
authority and audit are optional `.with_*()` calls, they are the calls that get dropped
during a refactor, and nobody finds out until an incident review. Discarding the trail is
still possible here, but only by naming `DiscardRecorder`, which is documented as
"deliberately verbose, deliberately greppable, and named so that it reads as a finding in
review" (`src/record.rs`).

The other thing it avoids is ceremony you did not need. A text answer does not require a
`FinishSpec` impl: `AgenticBuilder::text` uses the built-in `TextAnswer`, and the model's
reply is still schema-checked, `TextAnswer::validate` requires a string `answer` field, and
a reply without one is a protocol violation that spends a repair, not an answer that reaches
your code (`src/protocol.rs`).

## Reading the output

```
answer: Air scatters short (blue) wavelengths more than long ones (Rayleigh scattering), so the daytime sky looks blue.
(1 model round(s))
(1 step(s) recorded)
```

`answer:` prints only from the `RunOutcome::Finished` arm. `Stopped` and `Failed` carry no
`output` field at all, so there is nothing on those paths for a caller to mistake for a
conclusion.

`(1 model round(s))` is `usage.model_rounds`. `Usage` is readable from every outcome via
`RunOutcome::usage`, not just the finished one, spend is most worth knowing for the runs
that did not finish.

`(1 step(s) recorded)` is the line worth not skimming. One model call that concluded
produced exactly one `StepRecord` in the recorder: the conclusion. (`minimal_loop` prints
the kinds, where the same step shows as `#2 [Finish] Finished`.) The trail is emitted by the
session as it advances and persisted by the driver at every transition. It is not a summary
composed after the fact.

## How it works

The provider is a stand-in that replays one reply, in the raw shape a real model would have
to produce:

```rust
let provider = Scripted::new(vec![
    r#"{"action":"conclude","answer":"Air scatters short (blue) wavelengths more than long ones (Rayleigh scattering), so the daytime sky looks blue."}"#,
]);
```

Nothing is bypassed: that string goes through the same `JsonProtocol` parse and the same
`TextAnswer::validate` a live reply would. The source header names the production swaps,
`known::openai(api_key)`, `OpenAiCompat::new("http://127.0.0.1:11434/v1", None)` for a local
Ollama, `AnthropicNative::new(base_url, api_key)` where the base URL is explicit so a gateway
can go there, or `GeminiNative::new(api_key)`.

Authority and audit sink, named once:

```rust
let caller = Caller::new("hello-run-1");
let recorder = InMemoryRecorder::new();
```

The whole run:

```rust
let outcome = AgenticBuilder::text(
    &provider,
    ChatParams::new("demo-model"),
    RunContext::new(&caller, &recorder),
)
.instructions("You are a concise, accurate science tutor.")
.ask("Why is the sky blue?")
.await;
```

`.instructions(..)` is your trusted text; the builder places it at the top of the system
prompt and appends the generated protocol block (and the tool catalog, empty here) beneath
it. `.ask(..)` becomes the single user turn. The builder assembles the prompt, applies the
default `Bounds`, builds the session and drives it through the same `Runner` the manual API
uses, it removes boilerplate, not guarantees (`src/agentic_runner.rs`).

The match is exhaustive on purpose:

```rust
RunOutcome::Finished { output, usage, .. } => { … }
RunOutcome::Stopped { reason, .. } => println!("stopped honestly: {reason}"),
RunOutcome::Failed { error, .. } => println!("failed: {error}"),
```

`RunOutcome` is deliberately **not** `#[non_exhaustive]`: a wildcard arm could lump a new
terminal state in with "finished", and reading a failure as a conclusion is exactly the
dishonesty the type exists to prevent (`src/runner.rs`).

## What this does NOT do

No tools. `AgenticBuilder::text` starts with an empty `ToolRegistry` and this example never
adds one, so nothing here exercises dispatch, the allow-list, or the tool-result fence.

No tenancy and no permissions. `Caller::new("hello-run-1")` sets a run id and nothing else,
`with_realm`, `with_principal` and `with_permissions` are all unused, so the registry's
permission check has nothing to check.

No endpoint. The "model" is one hard-coded string, and `Scripted` reports `with_usage(0, 0)`,
so the token counters stay at zero and the token and cost ceilings in `Bounds` are never
approached. Real transport failures, retries and rate limits are not in scope here.

No durable trail. `InMemoryRecorder` keeps steps in a `Mutex<Vec<StepRecord>>` for the life
of the process; a deployment supplies its own `Recorder` writing somewhere that survives a
restart.

This example prints its findings; it does not assert them, so it will not fail if the
behaviour changes silently, the recorded output is what catches that.

## See also

- [`minimal_loop`](../minimal_loop/), the same loop with the pieces visible: an explicit
  `FinishSpec`, a real tool, and the hand-written session/runner assembly this builder wraps.
- [`docs/getting-started.md`](../../docs/getting-started.md), this run in prose, followed by
  the step up to a typed conclusion and to driving the session yourself.

---

## The files here

| File | What it is |
|---|---|
| `main.rs` | the example itself, the whole thing, no other sources |
| `expected-output.txt` | this example's recorded output |

The recorded output is checked on every push by `scripts/check-examples.py`, which runs
the example and diffs stdout against it (normalising elapsed times and byte counts, which
genuinely vary). That is what stops this example drifting away from what it claims while
still exiting 0. If a change is intended, re-record with
`python scripts/check-examples.py --update` and read the diff it prints before committing.
