# Sessions

The `session` module is the heart: a sans-IO, bounded, resumable state machine.

## Public items

| Item | What it is |
|---|---|
| `AgenticSession<P>` | The state machine over a transcript, generic over the protocol |
| `SessionConfig<P>` | Protocol + `Bounds` + tool-result fence + budget nudge + prompt version |
| `ModelReply<'_>` | One reply as the driver observed it: content, token counts, attribution, cache flag |
| `Turn<F>` | What the driver must do next: `CallModel` / `RunTools` / `Finished` / `Stopped` |
| `SessionError` | Typed driver-misuse errors (`NotAwaitingModel`, `NotAwaitingTool`, `SessionOver`, `ToolResultCount`) |
| `SessionCheckpoint` | The serializable pause point |
| `AgenticSession::new` | Start over an initial transcript (system + grounding) |
| `AgenticSession::start` | The pending turn, **state-aware** (a resumed mid-tool session starts at `RunTools`) |
| `AgenticSession::feed_model_reply` | Feed one `ModelReply` → next turn |
| `AgenticSession::feed_tool_results` | Feed the batch's results **in call order** → each bounded, recorded, fenced; next turn |
| `ToolOutcome::for_tool` | Name the call an outcome answers, so the pairing is checked instead of trusted |
| `AgenticSession::feed_tool_result` | The one-call convenience over `feed_tool_results` |
| `AgenticSession::record_model_latency` | Report how long a model round took (the driver times its own call) |
| `AgenticSession::messages` | The transcript to send on the next model call |
| `AgenticSession::usage` | Accumulated `Usage` (tokens, cost, rounds, invocations, timings) |
| `AgenticSession::attributions` | Every distinct model/provider that has served a round, in first-use order |
| `AgenticSession::drain_steps` | Take the emitted `StepRecord`s (the driver persists them) |
| `AgenticSession::compact_with` | Apply a `ContextStrategy` to the transcript |
| `SessionConfig::with_output_scanner` | Deterministic `MarkerScanner` over every finish object; hits recorded as a note step BEFORE the finish |
| `SessionConfig::with_evidence_scanner` | The same scan over every tool result as it ENTERS the transcript, the half that does not depend on the model having echoed anything. A hit never blocks: the result is still fenced and still reaches the model |
| `SessionConfig::with_prompt_version` | Stamp every emitted step with the prompt version this session runs under |
| `AgenticSession::checkpoint` | Snapshot the session as plain data |
| `AgenticSession::resume` | Rebuild from a checkpoint under a freshly supplied config |

## Feeding a reply

A model reply is one value, not a positional triple, because a reply is more than its text
and its token counts. It may also say *what served it* and whether a cache answered:

```rust,ignore
// The minimum: content plus the token counts the provider reported.
let turn = session.feed_model_reply(ModelReply::new(text, prompt_tokens, completion_tokens))?;

// With attribution, what actually ran, from the transport rather than from configuration.
let turn = session.feed_model_reply(
    ModelReply::new(text, 120, 34).with_attribution(Attribution::new("gpt-4o-mini", "openai")),
)?;

// Driving a real `Provider`? The adapter already knows all of it.
let turn = session.feed_model_reply(ModelReply::from(&chat_reply))?;
```

`session.attributions()` then reports every distinct model/provider that has served the
run, in first-use order, and a *change* mid-run (a fallback firing, a gateway remapping a
deprecated id) also lands in the audit trail as a `Note` step, so the fact is
reconstructible from persisted records alone. A reply marked `served_from_cache()` has its
tokens reported but not charged; see the spend ceilings below.

## Bounds and honest stops

Every session runs under `Bounds` (defaults are production-proven):

| Bound | Default | On breach |
|---|---|---|
| `max_model_rounds` | 8 | `Stopped(RoundsExhausted)` |
| `max_tool_invocations` | 5 | **nudge, not stop**, the model is told to finish with what it has |
| `max_repairs` | 2 | `Stopped(RepairsExhausted)` |
| `wall_clock` | 120 s (inclusive ceiling) | `Stopped(WallClockExceeded)`; a zero bound refuses deterministically |
| `max_steps` | 40 | `Stopped(StepCapReached)` |
| `tool_result_cap_bytes` | 2000 | explicit truncation marker, never silently clipped JSON |
| `max_total_tokens` | 250 000 | `Stopped(TokenBudgetExhausted)` |
| `max_cost_micros` | 5 000 000 | `Stopped(CostBudgetExhausted)`, **only with declared `pricing`** |

A `Stopped` outcome is a first-class result, not an error: the consumer owns the fallback
(deterministic floor, human review, retry on other infrastructure). The framework never
fabricates a conclusion, `Finished` only ever carries a spec-validated value.

### Spend ceilings

The first six bounds constrain the *shape* of a run; the last two constrain its *bill*.
They are not redundant: eight rounds over a 200k-token context is a very different invoice
from eight rounds over a short one, and only the token ceiling sees the difference. Nor is
`ChatParams::max_tokens` a substitute, that caps **one completion** and says nothing about
a loop that makes eight of them over a growing transcript.

Cost accrual needs rates, and the framework cannot know what a model costs, so it asks:

```rust,ignore
let bounds = Bounds::default()
    .with_pricing(Pricing::per_million(2_500_000, 10_000_000))  // $2.50 / $10.00 per 1M
    .with_max_total_tokens(120_000)
    .with_max_cost_micros(250_000);                             // 25 US cents
```

`Pricing` is micro-currency (millionths of a unit) per 1,000 tokens, because per-token
prices sit far below the precision of an integer cent and floating-point money in a budget
check is a defect waiting to happen; `per_million` converts the rates vendors publish.
**With the default `Pricing::FREE` the accrued cost is always zero and `max_cost_micros`
never fires**, said plainly rather than hidden behind a plausible default, because a
budget that silently does not apply is worse than no budget. Token bounding always applies.

Both ceilings are checked *before* the session hands out another `CallModel` or `RunTools`,
never after a conclusion: a budget bars continuing, it never discards an outcome the model
already produced and the spec validated. `StopReason::is_budget()` separates these two
stops from the shape stops, because consumers route them differently, a spend stop usually
means escalate or re-plan, not retry with the same budget.

A round marked `served_from_cache` is the deliberate exception: its tokens are the original
call's, so they are reported in `Usage::cached_tokens` and excluded from the gated totals.
Charging them would make a cached run exhaust its budget sooner than an uncached one.

`Bounds::cost_ceiling_is_enforceable()` answers whether the cost ceiling can fire at all,
because a ceiling that cannot fire looks exactly like one that has not fired yet. A session
built with a deliberately-set ceiling over free pricing says so once through `tracing`.

A tool that drives a model of its own, `DelegateTool` running a specialist sub-agent, puts
its spend under these same ceilings by reporting it through `ToolContext::report_usage`. The
child's tokens are on the same invoice. What is *not* merged is loop shape: `model_rounds`
and `tool_invocations` stay this session's own, because their ceilings mean "how many times
may this loop go round".

### The ceiling that outlives a run

Every bound above caps **one** run. A thousand runs each finishing inside a $5 ceiling spend
$5,000, and every one of them honestly reports itself within budget, nothing above outlives
a run to notice.

A `SpendLedger` does. Attach one with `Runner::with_spend_ledger`, `AgenticBuilder`,
`AgenticRunner`, or `AgenticNode` for a workflow, and it is consulted before **every** model
call, the first one included, so a caller already over its limit never makes one. A denial
stops the run as `StopReason::LedgerDenied`, with the ledger's own words recorded as a driver
note in the audit trail; it is never a fabricated conclusion.

```rust,ignore
#[async_trait]
impl SpendLedger for MonthlyBudget {
    async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict {
        let spent = self.charge(caller.realm(), since_last_call).await;
        if spent > self.cap { LedgerVerdict::deny("over the monthly cap") }
        else { LedgerVerdict::Allow }
    }
}
```

`admit` is handed the spend **since the previous call**, not a cumulative total, so a ledger
needs no per-run state of its own. `settle` fires once when the run ends, whatever the
outcome, `admit` runs *before* a call, so the final round has no successor to report it, and
without settling every run under-counts by exactly its last round.

It scopes on the `Caller` it is handed. Give workflow nodes a real one through
`AgenticNode::for_caller_from`, or a graph arrives as one anonymous run that never ends: the
default node caller is anonymous with a run id of the node name.

## Prompt versioning

`SessionConfig::with_prompt_version("investigate/v7")` stamps every emitted `StepRecord`
with the version the session ran under. A prompt change is a behavioral change, so without
it an eval result cannot be attributed and a behavioral regression cannot be bisected. It
is denormalized onto every step on purpose: a persisted step row that carries its own
prompt version is bisectable without a join.

## Checkpoints

`checkpoint()` captures everything that is *data*: transcript, state position, counters,
usage, consumed wall clock, recorded attributions, undrained steps. It deliberately
excludes the config, protocol and bounds are *code*, re-supplied at `resume()`, so
checkpoints survive logic upgrades and stay plain JSON.

Two properties worth knowing:

- **Budgets survive the pause.** Consumed wall clock, tokens and accrued cost all ride in
  the checkpoint; a resumed session continues against the same ceilings. Pausing never
  launders a budget, resume a mid-batch session under a ceiling the accrued spend already
  exceeds and the queued call is refused rather than run.
- **`start()` is state-aware.** A session paused between a tool request and its result
  resumes at `Turn::RunTools`, the driver picks up exactly where the pause happened.
- **`pending_tools()` says what it is holding.** For a checkpoint parked mid-batch, the tool
  names the run is waiting on, what an approval queue displays, and what a resume checks.

### Resuming from a builder

`AgenticSession::resume` above re-supplies the config yourself. `AgenticBuilder::resume` does
the same assembly the builder does for a fresh run, system prompt, protocol wired to the
registry, bounds, scanners, and continues from the checkpoint instead of a new transcript.
`resume_streamed` and `resume_gated` are the same for the streaming and human-in-the-loop
drivers; a flow with two approvals needs the last one, since resuming ungated runs every
remaining tool unasked.

Configure the builder **exactly as it was configured for the parked run**. Mostly nothing can
check that, a checkpoint carries the transcript and the accounting, not a description of the
agent that produced them, so define the agent in one function both halves call. One half *is*
checked: a checkpoint parked on a tool this agent cannot dispatch is refused, naming the call
and what this agent does dispatch. Unchecked, that resume does not fail; the call is refused,
the refusal reaches the model as evidence, and the run concludes from it.

The at-most-once ledger does **not** cross that boundary by default. A registry with no
`IdempotencyStore` keeps an in-memory map and a resumed run builds a new registry, which is
right for a gated call that never ran and wrong for one that did.

### Stopping a run, and saying so

Dropping the run future stops the work immediately, which is the right way to stop it. What it
does not do is say why: the records end mid-run, and a reader cannot tell a cancelled run from
a crashed process. `StopReason::Cancelled` is how a run says a person stopped it, and reaching
it needs a session that outlives the dropped future.

That is a property of how you drive the run. It holds for `Runner::run`, which borrows a
session you own, and not for `AgenticBuilder::run` or `AgenticRunner::run`, which own the
session they build. `AgenticBuilder::assemble` hands both halves back, see
`examples/cancel_a_run`.

### The relay pattern (split execution)

A stateless HTTP endpoint can drive a session one reply per request:

```rust,ignore
// per request:
let mut session = AgenticSession::resume(config(), load_checkpoint(id)?);
let turn = session.feed_model_reply(ModelReply::new(&request.reply, prompt, completion))?;
// ... dispatch the RunTools batch locally, persist drained steps, save session.checkpoint() ...
```

This is how a central authority (prompts, tools, validation, disposition) runs inference
on a remote worker that only holds the transcript, proven in production by an
air-gapped-GPU executor topology.

### Batched tool requests

A reply may request several independent lookups at once (`{"action":"tools",…}`). The
driver receives the whole batch as one `RunTools` turn and decides how to run it;
`Runner` runs it concurrently. Results are fed back **in call order regardless of
completion order**, so the transcript does not depend on which tool finished first.

The batch is truncated to the remaining tool budget, and the model is told which calls
were dropped, in the transcript and in a `Note` step, because a model reading three results
where it asked for five otherwise concludes from evidence it never received.

### Cancellation

`Runner::run` is a future: **dropping it is cancellation.** The session it borrowed
remains valid and checkpointable at the last completed transition, and every completed step
is already persisted, the recorder is not optional, so this holds by construction. There
is no separate cancel API because none is needed, and a polled cancellation flag would be
strictly worse, since it cannot act until the current round returns.

What the drop does **not** do is say why. The session was borrowed, so it outlives the dropped
future: `session.stop_now(StopReason::Cancelled)` puts the decision in the trail, and the note
it emits rides out in `session.checkpoint()` or through the same drain-and-stamp the runner
does. `Cancelled` is the reason that means *a decision, not a ceiling*, it answers `false` to
`is_budget`, so a consumer routing spend stops does not escalate over a cancellation.

Skip it and a cancelled run is indistinguishable from a crashed process: steps, then nothing.

### The human-in-the-loop pattern

Checkpoint at any turn boundary, park the checkpoint, and resume after the human decides.
Because `Stopped`/review-style gating is consumer policy, the framework does not impose a
workflow, it guarantees the mechanics: lossless pause, budget continuity, state-aware
resume.

Driving the session by hand gives you that: `Turn::RunTools` hands you the pending call, and
you can simply not execute it. **`Runner::run_gated` gives you the same thing without
surrendering the runner**, the model calls, streaming, context strategy, step persistence,
timing and wall clock stay yours, and one closure decides each dispatch:

```rust,ignore
use polarstrike_agentic::runner::{GatedRun, ToolGate};

let gated = runner
    .run_gated(&mut session, &mut |tool, input| {
        if tool == "issue_refund" && input["amount"].as_u64() > Some(10_000) {
            ToolGate::Suspend
        } else {
            ToolGate::Execute
        }
    })
    .await;

if let GatedRun::Suspended { tool, input, usage, .. } = gated {
    // The tool did NOT run. `session.checkpoint()` parks it; a resumed run lands here.
}
```

`GatedRun` is a separate type rather than a new `RunOutcome` variant because only a gated
run can suspend, an ordinary `run` caller should not have to match an arm unreachable for
them.

A denied approval is not an error. Feed the refusal back as tool evidence and the model
reasons about it as a fact, "the refund was declined, tell the customer why", rather than
the run crashing. The suspension is written into the trail as a `Note` step naming the tool,
so a reviewer sees that the run stopped and what it stopped on.

### Streaming what a person can read

`RunnerEvent::TokenDelta` carries the **raw** transport chunk. Under a JSON protocol that is
the envelope, so a UI fed those renders `{"`, `action`, `":"`, `con`, `clude` before a word
of the answer, measured against a real model, eight of the first twelve deltas were
scaffolding.

`RunnerEvent::AnswerDelta` is the one to render: the runner asks the protocol to decode the
prose out of the partial reply and emits only the text not yet sent, so appending the deltas
reconstructs the answer and nothing already shown is retracted. `TextAnswer` names its own
prose field, so this works with no configuration; a spec with no single prose field emits
nothing rather than guessing, and a tool-call round emits none because there is no answer
yet.
