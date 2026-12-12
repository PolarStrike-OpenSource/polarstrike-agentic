# `pause_and_resume`

A long investigation that must survive a process restart: checkpoint the session to a string,
lose the process, and resume from those bytes with everything already spent still charged
against the run.

```sh
cargo run --features "client" --example pause_and_resume
```

## What this is for

You are running agentic work as jobs on a pool that reschedules them, spot instances, a
k8s deployment that rolls, a queue worker that gets evicted mid-task. The unit of work here is
a SOC triage investigation: alert 8812, encoded PowerShell on `web-02`, decide escalate /
contain / close. It gets one model round and one timeline query in, and then the pod goes
away. The investigation is neither finished nor cheap to start over.

So the run has to be storable as bytes, and the thing that picks it up has to continue the
same run rather than start a fresh one that happens to have the same transcript.

## What goes wrong without it

The trap is not "can I serialize it". A naive save/restore serializes the transcript and
restarts the budget, and once the budget restarts, every crash buys a fresh allowance of
rounds, tokens, spend and wall clock. A crash-looping worker then turns a 3-cent investigation
into a 30-cent one, and none of the ceilings ever fire, because each resumed copy is
comfortably under all of them. The ceiling is not wrong; it is measuring the wrong run.

`SessionCheckpoint` carries `usage`, `consumed` wall clock, `pending_steps` and `attributions`
alongside the transcript, so `AgenticSession::resume` continues a run instead of starting a
cheaper copy of it. The third act below is the control for that claim: the same checkpoint,
resumed under a token ceiling its pre-pause spend has already reached.

The audit trail has the same hazard in miniature. Steps the evicted worker emitted but never
persisted would die with it. They ride in `pending_steps`, and the sequence numbers continue
rather than restarting at 1, so records from before and after the pause form one ordered
trail, not two overlapping ones.

What the checkpoint deliberately does **not** carry is the `SessionConfig`, protocol, bounds,
tools. That is code, re-supplied at `resume`, which is why a checkpoint written by one build
still loads into the next one.

## Reading the output

The pause point, with its contents itemised:

```
  <<< the pod is evicted; the session was pending: another model call
  checkpointed 4 message(s), 1 unpersisted step(s), <N>ms of wall clock
```

Four messages (system contract, the alert, the model's tool request, the fenced timeline
result) and one step record the worker emitted but never wrote anywhere. The `<N>` placeholders
are the check script normalising times and byte counts that genuinely vary between runs.

The two accounting lines are the point of the whole example:

```
  at the pause:            rounds 1  tool calls 1  tokens 4380   spend $0.0153   tool time <N>ms
  after the resume:        rounds 3  tool calls 2  tokens 17350  spend $0.0599   tool time <N>ms
```

Three rounds, not two. Two tool calls, not one. The resumed run's usage *includes* everything
spent before the pause. That is the property, and a reader skimming for a zero here would be
looking for the wrong number.

Then the negative control:

```
  stopped honestly: token budget exhausted (ceiling was 4380 tokens)
  rounds are still 1 and the script still holds 1 unread reply, the restarted process never called the model
```

The ceiling is set to exactly what the run had already spent at the pause, and the spend gate
is inclusive (`>=`), so the resumed session stops in `start()` before handing out a turn. The
unread scripted reply is the evidence for *before*, not *after*: had the stop happened
post-call, the script would be empty.

## How it works

The budget declares pricing, because cost enforcement without it is decorative:

```rust
Bounds::default()
    .with_wall_clock(Duration::from_secs(5))
    .with_max_model_rounds(6)
    .with_pricing(Pricing::per_million(3_000_000, 15_000_000))
    .with_max_cost_micros(150_000) // 15 cents, hard.
```

`PricingTable::FREE` is the default, and with it accrued cost stays zero and
`max_cost_micros` can never fire.

Process #1 drives the sans-IO session by hand, `start()`, `feed_model_reply`,
`feed_tool_result`, which is what a driver that checkpoints between turns looks like. Then
the pause, taken while the session is mid-flight rather than at a tidy boundary:

```rust
let checkpoint = session.checkpoint();
…
serde_json::to_string(&checkpoint).expect("a checkpoint is plain serde data")
// `session`, and the whole process it stood for, dies here. Only `saved` lives.
```

Process #2 rebuilds everything that is code and restores only what is data. The `config`
helper is called fresh on each side of the pause, and the tool registry is rebuilt rather than
read out of the checkpoint:

```rust
let restored: SessionCheckpoint = serde_json::from_str(&saved).expect("the checkpoint round-trips");
let consumed = restored.consumed;
let mut session = AgenticSession::resume(config(&registry, investigation_bounds()), restored);
```

`session.remaining_wall_clock()` then reports the *remaining* budget, not the full one, the
pause did not refill it.

The third act is the one that would fail the example rather than narrate at it:

```rust
RunOutcome::Finished { output, .. } => {
    panic!(
        "BUDGET LAUNDERED, the resumed run concluded `{}` under a ceiling its \
         pre-pause spend had already reached",
        output.call
    );
}
```

followed by three assertions: that the restarted process added no model round, that its
scripted reply went unread, and that the pause carried real spend and real tool time in the
first place (without which the control proves nothing, a ceiling of zero tokens stops
everything).

## What this does NOT do

**Nothing actually restarts.** The three "processes" are three blocks in one `main`, in one
tokio runtime. What is real is the data boundary: only `saved`, a `String`, crosses from the
first block to the second. The `ToolRegistry` and `Caller` are shared across all three rather
than rebuilt, which a genuine restart would have to do, the source says as much where it
builds them.

**The string is not storage.** No disk, no database, no encryption, no access control on the
blob, and no demonstration of what happens when a checkpoint written by an older build is
loaded by a newer one. (The serialized shape is pinned separately, by
`tests/wire_compatibility.rs`.)

**The model is scripted.** Each block gets its own queue of canned replies with hand-written
token counts; nothing contacts an endpoint. The token totals in the output are the script's
numbers, so they are stable, not measured.

**The audit trail is in memory.** `InMemoryRecorder` holds the three persisted steps for the
duration of the process.

**Only the third act is enforced.** The verdict, the message count, the wall-clock arithmetic
and the `seq [1, 2, 3]` line are printed, not asserted, if they changed, only the recorded
output would notice. The budget-laundering claim is the one with a `panic!` and three
`assert`s behind it.

## See also

- [`hitl_approval`](../hitl_approval/README.md), the same checkpoint-and-resume mechanics one
  level up, at the workflow layer, where the pause is an approval gate rather than an eviction.
- [`cost_governance`](../cost_governance/README.md), the spend ceilings this example carries
  across a pause, examined on their own terms (pricing per model served, not per model asked
  for).
- [Pause, resume and cancel](../../docs/running/pause-and-resume.md) and
  [Budgets and honest stops](../../docs/concepts/budgets.md), what a checkpoint carries over and
  every limit a run has.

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
