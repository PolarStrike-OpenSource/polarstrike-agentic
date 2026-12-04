# `chat_history`

A multi-turn conversation held by the driver: the transcript is the state, each turn is one
bounded run over it, and the session's own message history, raw protocol-JSON assistant turns
and all, is carried forward verbatim. A `TranscriptWindow` keeps the growing chat under a
context budget: the contract and the opening turn stay pinned, the newest turns stay verbatim,
and the middle is dropped whole behind an explicit marker (never rewritten in place, so a
fence is never split open).

```sh
cargo run --features "client" --example chat_history
```

OFFLINE, runs with no network, no keys, no local models (the "user" turns and the
model replies are scripted).

---

## What this is for

You are building a chatbot. Somebody types, you answer, they type again, and at some point
one of them pastes a log and the transcript no longer fits a context window. Nothing in this
crate retains a conversation between runs: you hold a `Vec<Message>`, push the next user turn
onto it, and pass the whole thing in. This example is the shape of that loop, and of what a
compaction pass is allowed to do to it once the transcript stops fitting.

## What goes wrong without it

**Re-injecting the answer instead of the history.** The obvious move after a turn is to
append the validated answer as a plain assistant message. The source says why not:

> Re-injecting the VALIDATED answer as a bare-prose assistant turn would few-shot the model
> into the exact shape the protocol rejects; the session's own history is the one the next
> run must see.

The session stores the assistant turn as the reply content verbatim, which is protocol JSON,
not prose (`self.messages.push(Message::assistant(reply.content))` in `src/session.rs`), and
the output below shows exactly that. Feed the model three turns of bare prose and you have
taught it that bare prose is the house style, in the one place it looks hardest for a pattern.

**Compaction that rewrites messages in place.** A summariser that condenses the middle of a
transcript rewrites text, and the middle of an agentic transcript contains fenced tool
results and assistant turns. `TranscriptWindow` refuses the whole class of problem: a message
either survives byte-identical or is removed whole,

> so a fence is never split open and an assistant message is never altered into words the
> model did not say.

**Assuming the budgets bound the conversation.** They do not, and the source says so:

> Each turn is a fresh session under a fresh default `Bounds` envelope: the budgets bound ONE
> run, and nothing here bounds the conversation as a whole. The driver owns the cross-turn
> ceiling, in production, accumulate `outcome.usage()` across turns and tighten
> `SessionConfig::with_bounds` (or stop) as the conversation spends.

A chat can therefore spend without limit while every individual turn stays comfortably inside
its budget. That ceiling is yours to add.

## Reading the output

Three turns produce seven messages in all. The final transcript has six:

```
final transcript (6 message(s)):
  [System] You are the observatory's night-shift assistant. Answer briefly.
PROTOCO…
  [User] My name is Freyja and I run the night shift at the observatory.
  [User] [transcript compacted by the context strategy: 2 message(s), <N> chars …
  [Assistant] {"action":"conclude","answer":"Logged. The dome drift is benign; watch t…
  [User] Remind me, who am I, and what do I run?
  [Assistant] {"action":"conclude","answer":"You are Freyja, and you run the night shi…
```

(Each display line is cut at 72 characters by the example's own `preview` helper. That is
why the `[System]` entry wraps mid-word into the protocol block the session prompt carries.
`<N>` is `scripts/check-examples.py` normalising a character count that genuinely moves.)

The third line is the compaction. Two whole messages left and one framework-authored marker
took their place, inserted as a `User`-role message by `TranscriptWindow`, saying how many
messages and how much text went. Nothing was rewritten; the marker is an addition, not an
edit.

The fourth line is the point about carrying history forward: the assistant turn in the
transcript is `{"action":"conclude","answer":"…`, the raw protocol object, not the extracted
string the user saw.

The second line is what survived. `My name is Freyja…` sits at index 1, inside the pinned
head, so it was still there after a pass that dropped the two messages immediately following
it, including the pasted log.

```
pinned opening turn survived every pass : true
window dropped the middle with a marker : true
```

Both are computed at the end from the final transcript, the first checks that one of the
first two messages still contains `Freyja`, the second that some message starts with
`[transcript compacted`. They are checks, not assertions: a `false` would print and the
process would still exit 0.

## How it works

The driver owns the transcript, and each turn is a fresh session over everything so far:

```rust
let mut transcript = vec![Message::system(system)];
for user_turn in user_turns {
    transcript.push(Message::user(user_turn));
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        transcript,
    );
    … runner.run(&mut session).await …
    transcript = session.messages().to_vec();
}
```

The last line is the load-bearing one: what comes back out is the session's own history, with
the assistant turns exactly as the model produced them.

The window is attached to the runner, not to a session, so it applies to every turn:

```rust
let window = TranscriptWindow::default()
    .with_char_budget(1_500)
    .with_keep_recent(2);
let runner = Runner::new(…).with_context_strategy(&window);
```

The runner compacts at the top of each `Turn::CallModel`, before the provider call
(`src/runner.rs`). The defaults are a 60,000-char budget and `keep_recent: 8`; both are shrunk
here so that a three-turn demo actually crosses the threshold. `TranscriptWindow` pins the
first two messages (`head = transcript.len().min(2)`, the contract and the opening turn),
keeps the newest `keep_recent` verbatim, and drops from the middle oldest-first, only as many
as it takes to fit.

What forces the compaction is the realistic thing:

```rust
let log_paste = format!(
    "Also, here is tonight's raw sensor log so you have it: {}",
    "DOME-SENSOR warn drift=0.03; MOUNT-FW notice pending; ".repeat(24)
);
```

A pasted log in turn two, which is how a real chat transcript blows its budget, rather than
by slow accumulation.

## What this does NOT do

**It registers no tools, so it never exercises the fence half of the property it opens
with.** `main.rs` builds a bare `ToolRegistry::new()` and registers nothing; the protocol is
`TextAnswer` with no tool names, and all three scripted replies are `conclude` actions. No
tool is ever invoked, so `tool_result_fence` never wraps anything and no fenced evidence
enters this transcript. The claim that compaction "never splits a fence open" is true of the
strategy, `src/context.rs` drops whole messages behind a marker rather than rewriting them,
but what this run demonstrates is only the assistant-turn half of it. For a transcript that
actually carries fenced tool results, see `examples/minimal_loop` or
`examples/production_pipeline`.

**It does not show that the model used the pinned turn.** The three replies are scripted
strings; `"You are Freyja, and you run the night shift at the observatory."` was written into
the source, not recalled. What the example shows is that the message naming Freyja was still
in the transcript the third model call received. Whether a real model would use it is a
question this example cannot answer.

**A compaction shortfall is reported, but not by this example.** When the pinned head and the
kept tail meet, nothing is eligible and `TranscriptWindow` reports `over_budget`. That reaches a
streaming driver as `RunnerEvent::ContextOverBudget`, see
[`streaming_offline`](../streaming_offline/) for the event wired up, and every driver as a note
in the audit trail, once per run, because the recorder is not optional. It used to be dropped
entirely under plain `Runner::run`, so the first sign was the provider refusing an oversized
transcript, arriving as a `RunOutcome::Failed` that said nothing about why it was coming.

**The budget is not tokens.** `char_budget` is compared against the sum of
`Message::content.len()`, a byte length, and a model's real limit is in tokens. It is a
stand-in that keeps a transcript from growing without bound; it is not a measurement of what
the endpoint will accept.

**Nothing bounds the conversation.** As above: fresh `Bounds` per turn, no cross-turn ceiling.
The example accumulates an `InMemoryRecorder` across all three turns and never reads it.

**Compaction is positional, not semantic.** The middle is eligible regardless of role, this
run dropped an assistant turn and a user turn together. If your transcript's growth is fenced
tool evidence and the assistant turns must survive every pass, that is `EvidenceCompactor`'s
preservation contract, not this one.

This example prints its findings; it does not assert them, so it will not fail if the
behaviour changes silently, the recorded output is what catches that.

## See also

- [`docs/memory-and-context.md`](../../docs/memory-and-context.md), `EvidenceCompactor` vs
  `TranscriptWindow` side by side, and which preservation contract fits which transcript
  shape.
- [`hello_run`](../hello_run/), the single-turn version, where the driver holds nothing
  between runs because there is nothing to hold.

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
