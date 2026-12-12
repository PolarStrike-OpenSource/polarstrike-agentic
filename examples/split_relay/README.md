# `split_relay`

Split / relay execution, the framework's most unusual property. The reasoning loop is a
**sans-IO state machine**, so the model calls can happen *anywhere*: a central authority owns
the prompt, tools, validation, budgets, and audit trail, while inference runs on a remote
(even air-gapped) worker. The session's `feed_*` calls **are** the relay protocol.

```sh
cargo run --features "client" --example split_relay
```

OFFLINE, runs with no network, no keys, no local models.

## What this is for

Inference has to happen somewhere that is not where your data and your policy live: a GPU pool
in another network segment, a batch queue, a partner's endpoint, an enclave with no outbound
route of its own. Everything that decides what the run is allowed to conclude, the system
contract, the tool set, the budget, the schema a conclusion must satisfy, has to stay on the
machine that owns the data.

This example is the smallest possible shape of that split. The session is built centrally; the
only thing that crosses the boundary is a transcript going out and a string coming back.

## What goes wrong without it

The usual shape of a reasoning loop is a function that owns its HTTP client: it renders the
prompt, calls the endpoint, parses the reply, runs a tool, calls again. That loop cannot be cut
in half, so when inference has to move, one of two things happens.

Either the loop is re-implemented on the worker side, and a re-implementation is exactly where
the schema validation, the spend ceilings and the step records get left out, because those are
the least visible parts and the ones nobody notices missing until an incident.

Or the tools and their credentials are shipped out to the worker so it can run the whole thing
in one place, which puts the tenancy check and the secrets on the least-trusted machine in the
picture.

The sans-IO inversion removes the choice. `AgenticSession` performs no IO: it hands the driver
a `Turn` and waits to be fed the result. Those `feed_*` calls are the relay protocol, and they
are the only coupling, whatever carries the transcript out and the text back (HTTP, a queue, a
courier) leaves the state machine, its `Bounds` and its `FinishSpec` untouched and in place.

Two consequences worth stating plainly. `Message` derives `Serialize`/`Deserialize`, so
`session.messages()` genuinely is a wire payload rather than a metaphor. And the typed
conclusion is produced *centrally*: the worker returns text, and `JsonProtocol` parses it and
`AnswerSpec::validate` types it on the authority's side. A worker that is broken, out of date,
or hostile can return anything it likes; what it cannot do is return a conclusion that skipped
the contract.

## Reading the output

One line, which is the honest scale of this example:

```
answer: Paris
```

The word came from the "remote" worker. The *type* did not. `Paris` is the `String` that
`AnswerSpec::validate` produced after `JsonProtocol` parsed the worker's
`{"action":"conclude","answer":"Paris"}`, so what reached the `Turn::Finished` arm had already
been through the contract. A reply that did not parse, or an object with no string `answer`
field, would have been treated as a protocol violation and routed into bounded repair instead;
that path is not exercised here.

## How it works

The central side builds the whole session, protocol, contract, transcript, and nothing about
it mentions a transport:

```rust
let mut session = AgenticSession::new(
    SessionConfig::new(JsonProtocol::new(AnswerSpec)),
    vec![
        Message::system("You answer in one word."),
        Message::user("What is the capital of France?"),
    ],
);
```

The driver is the only part that knows where inference happens, and the seam is two lines:

```rust
Turn::CallModel => {
    // `session.messages()` is exactly what you'd serialize and send to a remote
    // inference worker; the reply is exactly what it sends back.
    let reply = remote_infer(session.messages());
    turn = session
        .feed_model_reply(ModelReply::new(&reply, 0, 0))
        .expect("driver sequencing");
}
```

`feed_model_reply` returns the next `Turn`, so the loop is driven by the session rather than by
the driver's own control flow. The `expect` there is for driver-sequencing bugs only, feeding
a model reply when a tool result is owed. Model misbehaviour is not an `Err`; it is handled
inside the loop as bounded repair.

`Turn` is deliberately exhaustive, no `#[non_exhaustive]`, so a driver that does not handle
every state fails to compile rather than silently doing nothing:

```rust
Turn::RunTools { .. } => unreachable!("this demo registers no tools"),
```

And the stand-in for the remote call, whose signature is the whole point:

```rust
fn remote_infer(_transcript: &[Message]) -> String {
    r#"{"action":"conclude","answer":"Paris"}"#.to_string()
}
```

Transcript in, text out. Replace the body with an HTTP request, a queue publish, or a blocking
read from a serial cable and nothing above changes.

## What this does NOT do

**There is no relay.** `remote_infer` ignores its `_transcript` argument entirely and returns a
constant. Nothing is serialized, nothing is sent, and none of the failure modes of a real
relay appear here: no timeouts, no partial responses, no worker returning a reply that belongs
to a different run, no authentication of the worker or of the authority. What this example
shows is the shape of the seam, not a working relay.

**Nothing is being accounted.** `ModelReply::new(&reply, 0, 0)` reports zero prompt and zero
completion tokens and no attribution, so nothing accrues against `max_total_tokens` or
`max_cost_micros`. A real relay must carry the worker's reported counts back through
`ModelReply`, a spend ceiling over a token count nobody supplies is not a ceiling.

**Nothing is recorded.** The driver is hand-written and never calls `drain_steps`, so the
`Finish` step the session emits is dropped when `main` returns. "The central authority owns the
audit trail" is true of where the records are *emitted*; making them durable takes a sink.

**No tools.** The session is built with `JsonProtocol::new` rather than `for_registry`, so
there is no registry and no bare-verb allow-list, and the `Turn::RunTools` arm is unreachable by
construction. The more interesting half of a split deployment, a tool dispatched under the
authority's own `Caller` while inference happens elsewhere, is not shown here.

**One round.** The loop body executes once. Repair, ceilings, compaction and multi-round
behaviour are all untouched.

This example prints its finding; it does not assert it, so it will not fail if the behaviour
changes silently, the recorded output is what catches that. The `unreachable!` is the only
enforcement, and it would fire only if the session asked for a tool it was never given.

## See also

- [`pause_and_resume`](../pause_and_resume/README.md), the same hand-driven seam with more
  weight on it: a real tool dispatched locally via `registry.dispatch(&tool, &input, &caller)`,
  and a checkpoint taken between two turns.
- [Run inference somewhere else](../../docs/running/split-execution.md) and
  [Drive the loop yourself](../../docs/running/drive-the-loop.md), what each side holds and what each
  turn asks of you.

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
