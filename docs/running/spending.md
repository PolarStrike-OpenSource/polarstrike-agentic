<!-- description: Declare what models cost, cap a run, and hold a person, a customer or a month to a limit across many runs. -->
<!-- tags: polarstrike-agentic, Spending -->

# Control spending

There are two questions. How much may one run spend? That is a [bound](../concepts/budgets.md). How much may this customer spend this month? That needs a ledger, because a run knows nothing about the runs before it.

## Declare prices per model

Cost is calculated from the model that answered, not the one you asked for. A gateway can send a request to a more expensive model, and the run notices.

```rust,ignore
let prices = PricingTable::flat(Pricing::per_million(30_000_000, 150_000_000))
    .with_model("small-model", Pricing::per_million(150_000, 600_000))
    .with_model("large-model", Pricing::per_million(3_000_000, 15_000_000));

let bounds = Bounds::default()
    .with_pricing_table(prices)
    .with_max_cost_micros(250_000);
```

Prices are in millionths of your currency for a million prompt tokens and a million completion tokens. The first line is the price for any model you did not list. Set it high: a model you forgot should stop a run early, not let it run for free.

Without prices the cost is always zero and a cost ceiling never fires. `bounds.cost_ceiling_is_enforceable()` tells you whether yours can, so you can check it when your program starts.

Providers that read part of a prompt from their own cache charge less for it. [Set those rates](../reference/api/limits-and-prices.md) with `with_cache_rates`, or the whole prompt counts at the full price.

## Read what a run cost

Every outcome carries its usage, also when it stopped or failed.

| On `outcome.usage()` | What it counts |
| --- | --- |
| `total_tokens()` | Tokens paid for, which is what the ceiling checks |
| `cost_micros` | The cost at your prices, or zero without prices |
| `cached_tokens` | Tokens answered from your own response cache, which cost nothing |
| `observed_tokens()` | Both together, for planning capacity |
| `cache_hit_percent()` | How much of the prompt the provider read from its cache |
| `model_rounds`, `tool_invocations` | How much work the run did |

## Set a limit across runs

A `SpendLedger` is asked before every model call. It learns what was spent since it was last asked, and says whether the run may go on.

**src/main.rs**

```rust
use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::tool::tool_async_trait;

/// Tokens left this month. Keep this in your database, one row per customer.
struct Month {
    left: Mutex<u64>,
}

#[tool_async_trait]
impl SpendLedger for Month {
    async fn admit(&self, _caller: &Caller, since_last_call: Usage) -> LedgerVerdict {
        let mut left = self.left.lock().expect("one run at a time here");
        *left = left.saturating_sub(since_last_call.total_tokens());
        if *left == 0 {
            LedgerVerdict::deny("the plan for this month is used up")
        } else {
            LedgerVerdict::Allow
        }
    }

    async fn settle(&self, _caller: &Caller, since_last_call: Usage) {
        let mut left = self.left.lock().expect("one run at a time here");
        *left = left.saturating_sub(since_last_call.total_tokens());
    }
}

#[tokio::main]
async fn main() {
    let provider = OneAnswer;
    let recorder = InMemoryRecorder::new();
    let month = Month {
        left: Mutex::new(2_500),
    };

    for number in 1..=4 {
        let caller = Caller::new(format!("question-{number}")).with_realm("acme");
        let outcome = AgenticBuilder::text(
            &provider,
            ChatParams::new("demo-model"),
            RunContext::new(&caller, &recorder),
        )
        .with_spend_ledger(&month)
        .ask("What are your opening hours?")
        .await;

        match outcome.stop_reason() {
            None => println!("question {number}: answered"),
            Some(reason) => println!("question {number}: {reason}"),
        }
    }
}

/// A model that always gives the same answer, for 1,000 tokens.
struct OneAnswer;

#[provider_async_trait]
impl Provider for OneAnswer {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        Ok(ChatReply::new(r#"{"action":"conclude","answer":"Nine to five."}"#).with_usage(900, 100))
    }
}
```

**Output**

```text
question 1: answered
question 2: answered
question 3: answered
question 4: spend ledger denied the next model call
```

`admit` runs before a call. `settle` runs once at the end, with what was spent after the last `admit`. Subtract in both, or the last round of every run is free.

The reason you give in `deny` goes into the [record](../operate/records.md), not to the model.

## Write a ledger that holds

* **Change the balance in one step.** Two runs of the same customer can ask at the same time. Use one `UPDATE` in your database, not a read and then a write.
* **Decide what an outage means.** If your database does not answer, `deny` stops spending and `Allow` keeps the service up. Choose on purpose.
* **Expect a small overshoot.** The last call is counted after it happened. Leave a margin if the limit is a contract.
* **Compare with the invoice.** A call that was cut off may have been billed without reporting its tokens.

## Cover delegates and workflows

What a specialist spends through a [`DelegateTool`](../tools/delegation.md) is charged to the ledger of the run that called it, when the specialist returns. Give it its own bounds, so a single request cannot use up the month. For a [workflow](../workflows/limit-and-record-a-workflow.md), attach it to the runner once with `GraphRunner::with_spend_ledger`. Every step then counts, including the steps of nested workflows.

## Next steps

* [Budgets and honest stops](../concepts/budgets.md)
* [Survive outages](../models/resilience.md)
* [Records and usage](../reference/record-fields.md)
