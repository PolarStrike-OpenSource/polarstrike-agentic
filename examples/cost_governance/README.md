# `cost_governance`

A support desk that must never quietly overspend on a ticket: a hard per-ticket money ceiling
that still holds when a fallback moves the run onto a model a hundred times the price of the
one the configuration named.

```sh
cargo run --features "client" --example cost_governance
```

## What this is for

You run a support desk where one ticket has a hard money ceiling, here $0.50. Your
configuration names a cheap model, but requests go through a gateway sitting in front of
several deployments: it fails over when the configured deployment is rate-limited, and it
remaps ids when a deployment is retired or previewed. Which model actually answered a round
is therefore a fact that arrives *with the reply*, and your settings screen does not know it.

## What goes wrong without it

Three separate ways a spend ceiling stops applying, each of which looks like a working
budget right up until the invoice.

**Billing the model you configured.** `AgenticSession` resolves the rate from
`reply.attribution`, what the transport reported, precisely because the alternative
under-counts every round after a switch, which is exactly when an expensive secondary has
taken over. In this run the two figures differ by 126x.

**Declaring no pricing at all.** `Bounds::default()` carries `PricingTable::FREE`; with a
free table accrued cost is always zero and `max_cost_micros` can never fire. This is stated
in `bounds.rs` rather than papered over with a plausible default, because a budget that
silently does not apply is worse than no budget. The example prints
`pricing declared : yes` for the same reason.

**Failing open on an unpriced model.** `PricingTable::rate_for` returns the table's default
for an id it does not know *and* for a reply that named no model at all. If it returned zero
instead, the ceiling would switch itself off at the one moment it exists for: a gateway
serving something nobody priced.

## Reading the output

The ledger, recomposed round by round from the model each reply reported:

```
  round 1  desk-gateway/desk-mini                4000 +  300 tok     $0.000780   running $0.000780
  round 2  desk-gateway/desk-pro                 9000 +  700 tok     $0.187500   running $0.188280
  round 3  desk-gateway/desk-pro-2026-preview   10000 +  300 tok     $0.345000   running $0.533280  <- in no price list: billed at the table DEFAULT
```

Nothing in the session asked for either move. Round 2 is a failover; round 3 is a remap onto
an id that is in no price list, and it still bills, at the table default, which this
configuration deliberately set to the most expensive tier the desk could be routed to.

The size of the mistake being avoided:

```
  billed at `desk-mini` for every round : $0.004230
  billed by the model each reply reported       : $0.533280   (126x more)
```

The ceiling that did *not* fire:

```
  tokens         : 24300 of 120000, the token ceiling was nowhere near firing, so nothing but the COST ceiling saw the price change
```

Tokens bound the *shape* of the bill. The run's token consumption was unremarkable; only the
cost ceiling noticed that a round had become more expensive per token.

The audit trail, and the line worth not skimming past:

```
  #1 [Invoke] Tool: ticket_history, Tool `ticket_history` returned.
  #2 [Note] Model changed, Model changed: desk-gateway/desk-mini → desk-gateway/desk-pro
  #3 [Invoke] Tool: refund_policy, Tool `refund_policy` returned.
  #4 [Note] Model changed, Model changed: desk-gateway/desk-pro → desk-gateway/desk-pro-2026-preview
  #5 [Note] Session stopped, cost budget exhausted
```

There are three model rounds but only **two** `Invoke` steps. Round 3 asked for
`ticket_history` again and it was never dispatched: the session's tool gate consults the
spend ceiling before handing out a tool turn, so the ceiling bars a tool call as well as a
model call. And the two model changes are recorded facts with step numbers, not a footnote
someone has to reconstruct from an invoice later.

## How it works

The pricing table, and the choice that makes it fail closed:

```rust
PricingTable::flat(Pricing::per_million(30_000_000, 150_000_000))
    .with_model(CONFIGURED_MODEL, Pricing::per_million(150_000, 600_000))
    .with_model(FALLBACK_MODEL, Pricing::per_million(15_000_000, 75_000_000))
```

The default is not an average. It is the most expensive tier this desk could plausibly be
routed to. Every model the table does not name bills at it.

Two ceilings, declared together because they are not redundant:

```rust
let bounds = Bounds::default()
    .with_pricing_table(pricing.clone())
    .with_max_cost_micros(CEILING_MICROS)
    .with_max_total_tokens(TOKEN_CEILING);
```

`with_pricing_table` is what makes `with_max_cost_micros` mean anything; without declared
pricing the cost ceiling is inert.

The one channel a silent model change travels down:

```rust
Ok(ChatReply::new(round.reply)
    .with_usage(round.prompt_tokens, round.completion_tokens)
    .served_by(GATEWAY, round.served_model))
```

`served_by` is how a failover or a remap reaches the session in production too, the real
adapters stamp it from the endpoint's own response, not from `ChatParams`.

The printed ledger is recomputed through the same public API the session bills with:

```rust
let rate = pricing.rate_for(Some(round.served_model));
let cost = rate.cost_micros(round.prompt_tokens, round.completion_tokens);
ledger = ledger.saturating_add(cost);
```

That is why the output can say the ledger "lands on" the session's own figure: both go
through `PricingTable::rate_for`, so the narration cannot drift from the enforcement. Money
is `u64` micro-currency throughout, a budget check never touches a float.

## What this does NOT do

The provider is scripted and in-process. The failover and the remap are three fixed entries
in `served_rounds()`; there is no gateway, no network and no key. A real deployment supplies
an adapter that reports what served the round, `OpenAiCompat`, for instance, reads the
`model` field out of the response body and stamps it with `served_by`, falling back to the
requested id when the endpoint reports none.

The crate ships **no vendor price list**. `PricingTable` appears only in `bounds.rs` and
`session.rs`; every rate in this example is a constant in this file. Declaring and
maintaining the table is your job, and a rate that goes stale under-bills silently.

Cost is computed from the token counts the endpoint reports. The framework does not count
tokens itself, so an endpoint that mis-reports usage mis-bills the session.

The ceiling gates the *next* call and cannot un-bill a reply that already arrived, so a run
can exceed it by at most the round in flight, $0.033280 here, printed rather than glossed.

There are no assertions in this file. It prints its findings; it does not assert them, so it
will not fail if the behaviour changes silently, the recorded output is what catches that.
The last printed line begins `proven:`, but that is the example narrating what it displayed,
not a checked claim.

## See also

- [`resilient_provider`](../resilient_provider), the same failover seen from the transport
  side, using the crate's real retry / failover / cache stack rather than a script.
- [Control spending](../../docs/running/spending.md), prices, limits and a ledger across
  runs, and [which model answered](../../docs/operate/records.md#know-which-model-answered).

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
