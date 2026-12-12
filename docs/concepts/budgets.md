<!-- description: Every run has a ceiling on rounds, time, tokens and cost. What each one means and how to choose yours. -->
<!-- tags: polarstrike-agentic, Concepts, Budgets -->

# Budgets and honest stops

A model can ask for one more tool call forever. `Bounds` is what ends that, and every run has it whether you set it or not. When a run reaches a limit it stops and tells you which one. It does not pass off what it has as an answer.

## The limits

| Limit | Default | What happens at the limit |
| --- | --- | --- |
| Model rounds | 8 | Stops with `RoundsExhausted` |
| Tool calls | 5 | The model is told to conclude with what it has |
| Repairs after an invalid reply | 2 | Stops with `RepairsExhausted` |
| Wall clock | 120 seconds | Stops with `WallClockExceeded` |
| Recorded steps | 40 | Stops with `StepCapReached` |
| Size of one tool result | 2,000 bytes | The result is cut, with a marker that says so |
| Total tokens | 250,000 | Stops with `TokenBudgetExhausted` |
| Cost | 5.00, once you declare prices | Stops with `CostBudgetExhausted` |

Change only what you need:

**A tighter budget**

```rust,ignore
let bounds = Bounds::default()
    .with_max_model_rounds(4)
    .with_wall_clock(Duration::from_secs(30))
    .with_max_total_tokens(40_000);

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .with_bounds(bounds)
    .ask("Where is my order A-1001?")
    .await;
```

## Set a ceiling on cost

The framework cannot know what your model costs, so the cost ceiling needs your prices. `Pricing::per_million` takes the price of a million prompt tokens and a million completion tokens, in millionths of your currency.

**Stop at 25 cents**

```rust,ignore
let bounds = Bounds::default()
    .with_pricing(Pricing::per_million(2_500_000, 10_000_000)) // 2.50 and 10.00
    .with_max_cost_micros(250_000); // 0.25

assert!(bounds.cost_ceiling_is_enforceable());
```

> [!WARNING]
> Without prices, the cost of every run is zero and the cost ceiling never fires. The token ceiling always applies. `cost_ceiling_is_enforceable()` tells you which situation you are in.

## When a limit is checked

A limit is checked before the next model call or tool call. Two things follow:

* **A valid conclusion always wins.** If the reply that crossed the line is also a conclusion that passes your check, you get it.
* **The last round can go over.** A reply that already arrived has already been paid for, so a run can pass its ceiling by at most that one round.

## Read why a run stopped

**Choose what happens next**

```rust,ignore
match outcome.stop_reason() {
    Some(reason) if reason.is_budget() => println!("out of budget: {reason}"),
    Some(StopReason::WallClockExceeded) => println!("too slow, try again later"),
    Some(reason) => println!("stopped: {reason}"),
    None => println!("the run did not stop early"),
}
```

`is_budget()` is true for the token and cost ceilings. Those usually need a decision by a person or a smaller task. The others are often worth another try.

## What a budget covers

* The spending of a [specialist the run delegates to](../tools/delegation.md) counts toward the run that asked for it.
* A run that is [paused and resumed](../running/pause-and-resume.md) continues its budget. Pausing never refills it.
* Replies served from your own [response cache](../models/caching.md#answer-a-repeated-request-yourself) are reported but not charged, because nothing was spent.

Each of these limits one run. To limit a person, a customer or a month, use a [spend ledger](../running/spending.md#set-a-limit-across-runs).

## Next steps

* [Control spending](../running/spending.md)
* [Limits and prices](../reference/api/limits-and-prices.md)
* [Keep a record of every step](../operate/records.md)
