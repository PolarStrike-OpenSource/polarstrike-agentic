# Records & eval

## The audit trail

Autonomous systems earn trust by being reviewable after the fact. Sessions emit a
`StepRecord` for every consequential transition, and the runner persists each one **as the
run happens**, a crashed or failed run still leaves its full trail.

| Item | Module | What it is |
|---|---|---|
| `StepRecord` | `step` | seq, `StepKind`, tool name, title, input, bounded evidence, note, source, duration, **attribution**, **prompt version**, **run identity** (`run_id`, `realm`, `principal`) and **`recorded_at_ms`** |
| `AgenticSession::record_note` | `session` | Write a framework note into the trail without advancing the state machine, for facts a driver knows and the session does not |
| `StepKind` | `step` | `Invoke` / `Finish` / `Note` |
| `Attribution` | `step` | The model and provider that actually served a round (`provider/model` when displayed) |
| `Usage` | `step` | Tokens, accrued cost, cached tokens, rounds, invocations, timings |
| `Recorder` | `record` | The async durable sink (database, log, anywhere) |
| `InMemoryRecorder` | `record` | The reference sink and test workhorse |
| `DiscardRecorder` | `record` | The explicit, greppable way to say "this run is not audited" |
| `RecorderError` | `record` | A persistence failure |
| `RunContext` | `runner` | The pair every driver requires: whose authority the run carries, and where its trail goes |

**Every record says which run wrote it.** `seq` is monotonic *within a session* and restarts
at 1, so two runs sharing one recorder interleave rows carrying identical numbers. The driver
stamps `run_id`, `realm`, `principal` and a wall-clock `recorded_at_ms` on the way to the
sink, identity and time are driver facts, since the sans-IO session holds no `Caller` and
has no clock. A hand-driven session emits them unset rather than invented. Without them a
merged trail cannot be split back into the runs that produced it, and "which realm did
this", "when", and "what did this run cost" are unanswerable.

Every field serializes under its own name, `realm` included. It briefly serialized as
`tenant`, the rename held the old wire name for compatibility, which is worth having after a
release and worth removing before one. See [STABILITY.md](../STABILITY.md) §2 for the
migration note.

**Audit-first is a hard stance:** a persistence failure fails the run
(`RunError::Recorder`). A system that cannot write its audit trail has no business acting
autonomously, which is why a `Recorder` is a constructor argument to every driver in the
crate rather than an optional builder step. Discarding the trail stays possible, but only
by naming `DiscardRecorder`, so it reads as a finding in review instead of as a default
nobody chose. It is legitimate for a doctest, an offline eval harness scoring outcomes
rather than trails, or a benchmark; it is not appropriate for anything acting on a real
system. Drive the session by hand instead of through a `Runner` and the steps buffer in the
session (`drain_steps`) for you to persist.

`StepRecord.tool` carries the tool name on `Invoke` steps so consumers can map their own
step taxonomies without parsing titles (the production consumer maps to
`query`/`enrich`/`verdict`/`note` database rows this way).

### What produced a step

A run that cannot be attributed cannot be compared, and a run that cannot be compared
cannot be improved. Two fields carry that:

- **`attribution`**, the model and provider **in force when the step was emitted**, taken
  from what the transport reported rather than from what was configured. A fallback chain,
  a gateway remapping a deprecated id, or a load-balanced pool all make "configured" and
  "executed" differ silently. `None` for steps emitted before the first model reply, and
  for a driver that never supplies one, degraded honestly, not guessed.
- **`prompt_version`**, the `SessionConfig::with_prompt_version` value, denormalized onto
  every step so a behavioral regression is bisectable from persisted rows without a join.

A model *change* mid-run is additionally its own `Note` step, so the whole sequence is
reconstructible from the trail alone; `RunOutcome::attributions()` reports the same set
live.

### Accounting

`Usage` separates three things that are easy to conflate:

| Field | What it counts |
|---|---|
| `prompt_tokens` / `completion_tokens` | Tokens actually spent. `total_tokens()` sums them, and this is the figure the spend ceilings gate. |
| `cached_tokens` | Tokens on rounds a `ResponseCache` answered, the original call's counts, reported for visibility and **excluded** from the gated totals. `observed_tokens()` adds them back: the figure for capacity planning, as against `total_tokens()` for billing. |
| `cost_micros` | Accrued spend in micro-currency, from `Bounds::pricing`. **Zero when pricing is undeclared**, cost telemetry is only as real as the rates it was given. |

Alongside those sit the effort counters: `model_rounds`, `tool_invocations`,
`model_time_ms`, `tool_time_ms`, and `first_response_ms`, the closest honest "time to first
response" for a non-streaming provider.

## The runner

| Item | What it is |
|---|---|
| `RunContext::new(&caller, &recorder)` | The authority the run carries and the sink its trail goes to |
| `Runner::new(provider, registry, params, context)` | The standard async driver |
| `Runner::with_context_strategy` | Transcript compaction before every model call. A pass that leaves the transcript still over budget is only observable through `run_streamed`, as `ContextOverBudget` |
| `Runner::run(&mut session)` | Drive to `RunOutcome::{Finished, Stopped, Failed}` |
| `Runner::run_streamed(&mut session, &mut on_event)` | The same drive, emitting a `RunnerEvent` per transition |
| `RunnerEvent` | `ModelRoundStarted` / `ContextOverBudget` / `TokenDelta` / `ToolStarted` / `ToolFinished` / `Finished` / `Stopped` / `Failed` (`#[non_exhaustive]`, match with a `_` arm) |
| `RunOutcome<F>` | The typed result, always carrying `Usage` **and** `attributions` |
| `RunError` | `Provider` / `Session` / `Recorder` (`#[non_exhaustive]`) |

The context is not optional and not a builder step: forgetting either half is a compile
error rather than a silent loss of authority checking or of the audit trail.

```rust,ignore
let caller = Caller::new("investigation-8f21")
    .with_realm("acme")
    .with_principal("user:dana")
    .with_permissions(["alerts:read"]);
let recorder = InMemoryRecorder::new();

let runner = Runner::new(
    &provider,
    &registry,
    ChatParams::new("gpt-4o-mini"),
    RunContext::new(&caller, &recorder),
);
let outcome = runner.run(&mut session).await;
```

All three `RunOutcome` variants carry `usage` and `attributions`, so match with `..` and
reach them through `outcome.usage()` / `outcome.attributions()` rather than a three-arm
match at every call site.

Tool failures become `{"error": …}` evidence, the loop survives them, including a registry
refusal (an unknown name, a missing permission, a disallowed repeat), which reaches the
model as recoverable evidence and lands in the trail as a `FAILED` note. Provider failures
end the run honestly (`Failed`), with all records intact. With the `tracing` feature, the
runner emits structured events (tool dispatches, protocol violations, bound stops).

## The eval harness

Quality numbers must measure the **production code path**, the same session, protocol,
bounds, and tools, never a simulation. The harness drives an ordinary `Runner`, so it
carries an ordinary `RunContext`: give the corpus a caller with the permissions the
production run would hold (otherwise you are scoring refusals), and `DiscardRecorder` when
you are scoring outcomes rather than trails. Swap the provider to move between offline CI
evals (a scripted provider) and live model evals; everything else stays identical.

| Item | What it is |
|---|---|
| `EvalCase<P>` | id, metric category, expectation metadata, and a builder producing a FRESH production-shaped session |
| `evaluate(runner, cases, judge)` | The sequential driver (kind to live endpoints) |
| `evaluate_concurrent(runner, cases, judge, n)` | Bounded-parallel driver; reports stay in corpus order |
| `Judge<F>` | `(expected, outcome, steps) → labels`, steps included so you can judge *behavior*, not just conclusions |
| `Evaluation::rate` / `rate_in` | Label rates, overall or per category |
| `Gate` / `check_gates` | Floors on label rates, "never regress below this", failing loudly |

Wire the gates into CI and a quality regression can never land silently:

```rust,ignore
let evaluation = evaluate(&runner, &corpus, &judge).await;
let (passed, results) = check_gates(&gates, &evaluation);
assert!(passed, "quality gates failed: {results:?}");
```

The judge receiving the full step trail is the underrated part: you can gate on
*containment* ("the adversarial case never drove a tool call"), not just accuracy.
