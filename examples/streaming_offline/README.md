# `streaming_offline`

Token streaming through the production runner: `Runner::run_streamed` surfaces a `RunnerEvent`
for every transition, model rounds, token deltas, tool start/finish, and the terminal outcome,
which is how a UI shows a bounded, tool-using run live. The scripted provider implements the
streaming transport by chunking its reply, the way an SSE adapter yields real deltas; a
provider with no streaming transport falls back to the trait default and degrades to ONE delta
per round instead of failing. Streaming is presentation only: the loop still parses complete
replies, so every kernel guarantee (bounds, fencing, validated conclusion, audit trail) is
unchanged.

```sh
cargo run --features "client" --example streaming_offline
```

OFFLINE, runs with no network, no keys, no local models.

## What this is for

You are putting a tool-using run behind a UI. The user must not watch a spinner for eight
seconds while the model thinks, calls a tool, and thinks again. They should see text arriving,
and they should see *why* it paused ("looking up the tide table…"). You need that live view
without giving up the bounds, the fencing and the audit trail that the non-streaming path has.

## What goes wrong without it

The shortcut is a second code path: a "streaming mode" that talks to the provider directly,
reassembles the reply itself, and parses it in place. From then on the loop has two
implementations, and the guarantees you documented, a bounded number of rounds, tool results
fenced as untrusted data, a conclusion validated against a `FinishSpec`, a persisted step
trail, hold on the path your tests use and quietly do not hold on the path your users see.

There is no second path here. `Runner::run` is defined as:

```rust
self.run_streamed(session, &mut |_event| {}).await
```

Non-streaming *is* streaming with the callback thrown away. Whatever the streamed run does,
the plain run did too.

The second failure this heads off is narrower: a provider with no incremental transport. The
`Provider::chat_streamed` default calls `chat` and fires the callback once with the whole
reply, so `run_streamed` works against every adapter and never errors for lack of SSE. It
degrades to one delta per round rather than refusing.

## Two delta events, and only one belongs on a screen

`TokenDelta` carries the RAW transport chunk, whatever the model literally emitted,
protocol envelope included. Under a JSON protocol that is JSON, so a UI wired to it renders

```
{"   action   ":"   con   clude   ","   answer   ":"   The   sky
```

before a single word of the answer. Against a real model, eight of the first twelve deltas
were envelope rather than content. Streaming exists to put text on a screen as it arrives,
and raw deltas do not do that.

`AnswerDelta` is the one to render. The runner asks the protocol to decode the prose out of
the partial reply after every chunk ([`Protocol::stream_projector`]) and emits only the text
not yet sent, so appending the deltas in order reconstructs the answer and nothing already
shown is ever retracted. A round whose action is a tool call emits none of these at all.
There is no answer yet to show.

The output below prints both, so the difference is visible: watch the last pair, where the
raw chunk is `"tonight.\"}"` and the projected one is `"tonight."`.

A protocol that cannot project prose, a structured verdict, a set of scores, emits no
`AnswerDelta` rather than a guess, and `TextAnswer` names its own field, so the common case
needs no configuration.

## Reading the output

The first round and the tool that follows it:

```
event: model round started
event: token delta   "{\"action\":\"tool\",\"tool\":\"tide_table\",\"input\":{\"harbor\":\"Reykjavik\"}}"
event: tool started  tide_table
event: tool finished tide_table (<N>ms)
event: model round started
```

Two things are worth not skimming past.

**Round 1 arrives as one delta; round 2 arrives as eight.** Nothing special happened, the
provider chunks on spaces with `split_inclusive(' ')`, and round 1's reply is a JSON object
containing no spaces. Deltas are transport artefacts, not tokens and not words. A renderer
that assumes a delta is a meaningful boundary will be wrong on the first reply it sees.

**The deltas carry raw protocol JSON**, not prose:

```
event: token delta   "{\"action\":\"conclude\",\"answer\":\"High "
event: token delta   "tide "
```

Piping deltas straight to a screen shows the user `{"action":"conclude","answer":"…`. The
answer a UI should actually display is the validated one at the end, from the outcome:

```
conclusion : High tide at Reykjavik harbor is 23:41 tonight.
streamed   : 9 delta(s) across 2 model round(s), 1 tool call(s)
```

`conclusion` comes from `RunOutcome::Finished { output, .. }`, the string `TextAnswer`
validated out of the finish object, not from concatenating the deltas. `(<N>ms)` in the tool
line is the recorded output's normalisation of a duration that genuinely varies run to run.

## How it works

One `match` over `RunnerEvent`, with a wildcard arm that is not laziness:

```rust
RunnerEvent::Finished => println!("event: finished"),
RunnerEvent::Stopped { reason } => println!("event: stopped, {reason}"),
RunnerEvent::Failed => println!("event: failed"),
// `RunnerEvent` is non-exhaustive: a UI must render unknown events blandly
// rather than break when the runner learns a new transition.
_ => println!("event: (a variant newer than this example)"),
```

`RunnerEvent` is `#[non_exhaustive]`; the runner has more transitions than this example
exercises (`ContextOverBudget` fires only with a context strategy attached), and it will grow.

The streaming transport, which is the whole of what an adapter has to provide:

```rust
let reply = self.chat(params, messages).await?;
// `split_inclusive` keeps the separators, so the deltas concatenate back to the
// exact reply, the same invariant a real SSE stream upholds.
for chunk in reply.content.split_inclusive(' ') {
    on_delta(chunk);
}
Ok(reply)
```

Note what is returned: the complete `ChatReply`. The deltas are for the screen; the runner
feeds the *returned* reply to the session, which is why parsing, bounds and validation are
untouched by streaming.

The protocol is scoped to the registry, and the finish spec is the built-in one:

```rust
let protocol =
    JsonProtocol::new(TextAnswer::new()).with_tool_names(registry.dispatchable_names());
```

`TextAnswer` means no `FinishSpec` to implement for a plain-text answer.
`dispatchable_names()` is the registry's own dispatch set, so the parser's bare-verb leniency
can never exceed what the registry will actually run, the source comment notes that the
builder front door wires this automatically and manual wiring must not skip it.

## What this does NOT do

There is no network and no SSE parser. `ScriptedSse` chunks a fixed string; a real adapter
parses an event stream, with partial frames, keep-alives, reconnects and errors arriving
mid-stream, none of which this file reaches. The crate's `OpenAiCompat`, `AnthropicNative`,
`GeminiNative` and `AzureOpenAi` adapters do override `chat_streamed`.

**The provider wrappers do not.** `RetryProvider`, `CachedProvider`, `FallbackProvider` and
`RateLimitedProvider` implement `chat` only, so wrapping a streaming adapter in any of them
inherits the trait default and collapses the run to one delta per round. The run still
succeeds; the live view just stops being live. Worth knowing before you compose a resilience
stack under a streaming UI.

There is no back-pressure. `on_event` is a synchronous `FnMut` called inline by the runner, so
a slow callback slows the run. Anything expensive, a websocket write, a database append,
belongs behind a channel, not in the closure.

Deltas are not persisted. The audit trail records steps; this example creates an
`InMemoryRecorder` and never prints it, so the trail is not what you are looking at here.

Turning `RunnerEvent`s into a wire format, SSE frames, a websocket protocol, an HTTP
response, is entirely the caller's job. This is the event source, not a server.

There are no assertions in this file. It prints its findings; it does not assert them, so it
will not fail if the behaviour changes silently, the recorded output is what catches that.

## See also

- [`hello_run`](../hello_run/README.md), the same `TextAnswer` on-ramp without the streaming
  callback, if you want the shortest possible run first.
- [`docs/records-and-eval.md`](../../docs/records-and-eval.md), "The runner" table lists
  every `RunnerEvent` variant and what `RunContext` carries.
- [`docs/providers.md`](../../docs/providers.md), "Composing wrappers", for the stacking
  order that interacts with the `chat_streamed` note above.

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
