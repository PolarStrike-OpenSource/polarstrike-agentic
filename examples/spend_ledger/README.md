# `spend_ledger`

A realm whose per-run budget is respected by every single run, and whose *monthly* budget is
spent anyway, because a thousand runs each finishing inside a $5 ceiling spend $5,000, and
every one of them honestly reports itself within budget.

```sh
cargo run --features "client" --example spend_ledger
```

OFFLINE, runs with no network, no keys, no local models.

---

## What this is for

You sell triage per realm, and `acme` is on a monthly plan. Every ceiling this crate offers
before now, `max_model_rounds`, `max_tool_invocations`, `wall_clock`, `max_steps`,
`max_total_tokens`, `max_cost_micros`, bounds **one run**. That is the right shape for what
they do: they stop a runaway loop, a runaway transcript, a runaway bill *for the investigation
in front of you*.

None of them can see the second investigation, or the four hundredth.

## What goes wrong without it

Nothing looks wrong, which is the problem. Each run reaches `Finished`, well under its
ceiling, and reports a `Usage` a reviewer would sign off. The per-run budget is not
misconfigured and not bypassed. It is simply answering a different question from the one the
invoice asks.

This example makes that concrete: the per-run ceiling is 50,000 tokens and no run comes near
it, while the realm's whole month is 30,000. Runs 1–3 finish. Run 4 is refused.

## How it is built

A `SpendLedger` is the one authority that outlives a run. `MonthlyBudget` here keeps a
`BTreeMap` in memory; a real one is a row in a database, and the shape is identical.

```rust,ignore
#[async_trait]
impl SpendLedger for MonthlyBudget {
    async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict {
        let total = self.charge(caller.realm(), since_last_call.total_tokens());
        if total >= MONTHLY_TOKENS {
            LedgerVerdict::deny(format!("realm has spent {total} of its month"))
        } else {
            LedgerVerdict::Allow
        }
    }
}
```

Three details in that signature are load-bearing, and the printed ledger transcript shows each
one happening:

**It is handed a delta, not a total.** `since_last_call` is what the run spent since it last
asked. A cumulative figure would force every implementation to keep a `run_id -> last_seen`
map purely to avoid charging the same tokens on every round, and the implementation that
forgot would over-charge silently. Watch the `admit` lines: the first of each run charges `0`,
because nothing has been spent yet and the question is whether the run may start at all.

**`settle` closes the run.** `admit` is asked *before* a model call, so the last call of a run
has no successor to report it. Without `settle`, every run would under-count by exactly its
final round, silently, systematically, in the direction that costs money. The default
implementation delegates to `admit`, so a ledger that writes only `admit` is still charged
correctly; this one overrides it to label the line.

**It is consulted before the first call.** Run 4 spends nothing at all: the ledger refuses
before a single token is bought. A ledger asked only *after* a call would hand every
over-budget caller one free round, every time it asked.

## What to look for in the output

- Runs 1–3 finish, each spending 10,000 tokens against a 50,000-token per-run ceiling. Every
  one of them is a well-behaved run by its own accounting.
- The ledger transcript shows the running total crossing 30,000 during run 3.
- Run 4 stops with `LedgerDenied` having made **no model call**.
- The audit trail carries the ledger's own words as a step whose `source` is `driver`, not
  `framework`, the kernel did not observe this, the process around it asserted it. A stop
  whose cause lived only in a stream event would be one an auditor reading persisted records
  could not explain.

## What this deliberately does not do

**It does not replace the per-run ceilings.** They answer a different question and both
matter: the ledger stops the realm, `max_total_tokens` stops the loop. A run that goes
haywire inside its first round is caught by the per-run bound, which the ledger cannot see
because the ledger is only asked between rounds.

**It does not persist.** A `BTreeMap` in memory dies with the process. That is fine for an
example and wrong for a plan, put the counter where your billing lives.

**It does not scope itself.** A ledger keys on the `Caller` it is handed. Here that is
`Caller::new(run_id).with_realm("acme")`, so `admit` can key on the realm. Hand it a caller
with no realm and it has nothing to key on; in a graph, give nodes a real identity through
`AgenticNode::for_caller_from`, or every run of the workflow arrives as one anonymous run that
never ends.
