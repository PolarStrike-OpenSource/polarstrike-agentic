<!-- description: The limits of a run, what models cost and why a run stopped. -->
<!-- tags: polarstrike-agentic, API -->

# Limits and prices

`polarstrike_agentic::bounds`

The limits of a run, what models cost, and why a run stopped.

Every run has limits, even if you set none. Start with `Bounds::default()`. A limit on cost works only if you declare prices, because the framework cannot know what a model costs. The limit on tokens always works.

| Name | What it is for |
| --- | --- |
| [`Bounds`](#bounds) | The limits of one run |
| [`Pricing`](#pricing) | What one model costs, in millionths of your currency |
| [`PricingTable`](#pricingtable) | Prices for several models, and one for every model you did not list |
| [`StopReason`](#stopreason) | Why a run ended without a result |

## Bounds

The limits of one run. Start from `Bounds::default()` and change what you need.

A limit of zero on model calls, time, tokens or cost stops the run before the first model call. Tokens and cost can go over their limit by the call that was already running, never by a second one.

If you write down every field in your own code, a limit added in a later version does not compile until you choose a value.

| Field | Type | What it holds |
| --- | --- | --- |
| `max_model_rounds` | `u32` | How many times the model may be called. Default: 8. |
| `max_tool_invocations` | `u32` | How many tools may run. Default: 5. After that the model is asked to conclude. |
| `max_repairs` | `u32` | How many replies may have the wrong form. Default: 2. |
| `wall_clock` | `Duration` | How long the run may work. Default: 120 seconds. |
| `max_steps` | `u32` | How many steps the run may record. Default: 40. |
| `tool_result_cap_bytes` | `usize` | How large one tool result may be. Default: 2,000 bytes. A larger one is replaced by a marked preview. |
| `max_reply_bytes` | `usize` | How large one reply may be. Default: 32 MiB. A larger one is refused like a reply in the wrong form. It is not cut, because half a reply can mean something else. |
| `max_total_tokens` | `u64` | How many tokens the run may use, sent and received. Default: 250,000. |
| `max_cost_micros` | `u64` | What the run may cost, in millionths of your currency. Default: 5,000,000, which is 5.00. It needs prices. |
| `pricing` | `PricingTable` | What the models cost. Default: free. |

### cost_ceiling_is_enforceable

```rust,ignore
pub fn cost_ceiling_is_enforceable(&self) -> bool
```

Returns `true` if the limit on cost can stop a run. It cannot if no price is set.

Ask this in a test. A limit that cannot work looks the same as one that was not reached.

### with_max_model_rounds

```rust,ignore
pub const fn with_max_model_rounds(self, rounds: u32) -> Bounds
```

Limits how many times the model is called. Invalid replies count too. The run stops with [`StopReason::RoundsExhausted`](#stopreason).

Raise it when a task needs several lookups that depend on each other.

### with_max_tool_invocations

```rust,ignore
pub const fn with_max_tool_invocations(self, invocations: u32) -> Bounds
```

Limits how many tools may run. The run does not stop here. The model is asked to conclude with what it has.

If one reply asks for more tools than are left, the first ones run, and the model is told which ones did not.

### with_max_repairs

```rust,ignore
pub const fn with_max_repairs(self, repairs: u32) -> Bounds
```

Limits how often the model may send a reply again because it had the wrong form. The count covers the whole run. The run stops with [`StopReason::RepairsExhausted`](#stopreason).

With 0, the first invalid reply ends the run.

### with_wall_clock

```rust,ignore
pub const fn with_wall_clock(self, wall_clock: Duration) -> Bounds
```

Limits how long the run may work. The run stops with [`StopReason::WallClockExceeded`](#stopreason).

Set it below the time that your own caller is willing to wait.

### with_max_steps

```rust,ignore
pub const fn with_max_steps(self, steps: u32) -> Bounds
```

Limits how many steps the run may record. The run stops with [`StopReason::StepCapReached`](#stopreason).

Raise it together with the limits on model and tool calls.

### with_tool_result_cap_bytes

```rust,ignore
pub const fn with_tool_result_cap_bytes(self, bytes: usize) -> Bounds
```

Limits the size of one tool result. A larger one is replaced by a marked preview, so the model knows that something is missing.

### with_pricing

```rust,ignore
pub const fn with_pricing(self, pricing: Pricing) -> Bounds
```

Sets the price for every model that has no price of its own. The limit on cost works from now on.

### with_pricing_table

```rust,ignore
pub fn with_pricing_table(self, table: PricingTable) -> Bounds
```

Replaces all prices.

### with_model_pricing

```rust,ignore
pub fn with_model_pricing(self, model: impl Into<String>, rate: Pricing) -> Bounds
```

Sets the price of one model. Use the name the provider reports in its replies.

### with_max_total_tokens

```rust,ignore
pub const fn with_max_total_tokens(self, tokens: u64) -> Bounds
```

Limits the tokens of the whole run, sent and received. The run stops with [`StopReason::TokenBudgetExhausted`](#stopreason).

Every model call sends the conversation again, so a long run uses more tokens than it seems.

### with_max_reply_bytes

```rust,ignore
pub const fn with_max_reply_bytes(self, bytes: usize) -> Bounds
```

Limits the size of one reply. A larger one counts as a reply in the wrong form.

### with_max_cost_micros

```rust,ignore
pub const fn with_max_cost_micros(self, micros: u64) -> Bounds
```

Limits what the run may cost, in millionths of your currency. The run stops with [`StopReason::CostBudgetExhausted`](#stopreason).

It does nothing until you set a price with [`with_pricing`](#with_pricing) or [`with_pricing_table`](#with_pricing_table).

## Pricing

What one model costs, in millionths of your currency. A value of 10,000 is one cent.

```rust,ignore
use polarstrike_agentic::bounds::Pricing;

// 2.50 per million sent tokens, 10.00 per million received tokens.
let pricing = Pricing::per_million(2_500_000, 10_000_000);
// 1,000 tokens sent and 1,000 received.
assert_eq!(pricing.cost_micros(1_000, 1_000), 2_500 + 10_000);
```

| Field | Type | What it holds |
| --- | --- | --- |
| `prompt_micros_per_1k` | `u64` | The price of 1,000 sent tokens. |
| `completion_micros_per_1k` | `u64` | The price of 1,000 received tokens. |
| `cache_read_micros_per_1k` | `Option<u64>` | The price of 1,000 tokens that the provider read from its cache. Without a value the normal price applies, so a run can look more expensive than it was, never cheaper. |
| `cache_write_micros_per_1k` | `Option<u64>` | The price of 1,000 tokens that the provider stored in its cache. Without a value the normal price applies. Many providers charge more than that, so set it if you use a prompt cache. |

| Constant | What it is |
| --- | --- |
| `Pricing::FREE` | No cost at all. This is the default, and with it a limit on cost never stops a run. |

### per_1k

```rust,ignore
pub const fn per_1k(prompt_micros: u64, completion_micros: u64) -> Pricing
```

Creates prices per 1,000 tokens: sent, then received.

### per_million

```rust,ignore
pub const fn per_million(prompt_micros: u64, completion_micros: u64) -> Pricing
```

Creates prices per million tokens, the way most price lists show them: sent, then received.

### with_cache_rates

```rust,ignore
pub const fn with_cache_rates(self, read_micros: u64, write_micros: u64) -> Pricing
```

Sets the prices per 1,000 tokens for reading from the cache of the provider and for writing to it.

### with_anthropic_cache_rates

```rust,ignore
pub const fn with_anthropic_cache_rates(self) -> Pricing
```

Sets the cache prices in the ratio Anthropic publishes: reading costs a tenth of a sent token, writing costs 1.25 times as much.

Compare this with your own price list.

```rust,ignore
use polarstrike_agentic::bounds::Pricing;

// 3.00 per million sent tokens, so 0.30 read from the cache and 3.75 written to it.
let pricing = Pricing::per_million(3_000_000, 15_000_000).with_anthropic_cache_rates();
assert_eq!(pricing.cache_read_micros_per_1k, Some(300));
assert_eq!(pricing.cache_write_micros_per_1k, Some(3_750));
```

### effective_cache_read_micros_per_1k

```rust,ignore
pub const fn effective_cache_read_micros_per_1k(&self) -> u64
```

Returns the price for reading from the cache that is really used. It is the normal price if you did not set one.

### effective_cache_write_micros_per_1k

```rust,ignore
pub const fn effective_cache_write_micros_per_1k(&self) -> u64
```

Returns the price for writing to the cache that is really used. It is the normal price if you did not set one.

### cost_micros

```rust,ignore
pub const fn cost_micros(&self, prompt_tokens: u64, completion_tokens: u64) -> u64
```

Calculates what a call costs. A count that is far too large gives the highest possible value and never an error.

### cost_micros_cached

```rust,ignore
pub const fn cost_micros_cached(
    &self,
    prompt_tokens: u64,
    completion_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> u64
```

Calculates what a call costs, including the cache of the provider.

The tokens of the cache are added to the sent tokens, because providers report them separately.

### is_free

```rust,ignore
pub const fn is_free(&self) -> bool
```

Returns `true` if every price is zero. Then a limit on cost cannot stop a run.

## PricingTable

Prices for several models, and one for every model you did not list.

You need it when a run can switch models. You pay for the model that answered, not for the one you asked for. Use your highest price as the default, so that an unexpected model never looks cheap.

```rust,ignore
use polarstrike_agentic::bounds::{Pricing, PricingTable};

// Millionths of your currency per million tokens: sent, then received.
let table = PricingTable::flat(Pricing::per_million(3_000_000, 15_000_000))
    .with_model("small-model", Pricing::per_million(250_000, 1_250_000));

assert_eq!(table.rate_for(Some("small-model")).cost_micros(1_000_000, 0), 250_000);
// A model without a price of its own gets the default, never zero.
assert_eq!(table.rate_for(Some("swapped-by-a-gateway")).cost_micros(1_000_000, 0), 3_000_000);
```

| Field | Type | What it holds |
| --- | --- | --- |
| `default` | `Pricing` | The price of every model that is not listed. |
| `by_model` | `BTreeMap<String, Pricing>` | The listed prices, by the name of the model in its replies. |

| Constant | What it is |
| --- | --- |
| `PricingTable::FREE` | Everything is free. This is the default. |

### flat

```rust,ignore
pub const fn flat(rate: Pricing) -> PricingTable
```

Creates a table in which every model has the same price.

### with_model

```rust,ignore
pub fn with_model(self, model: impl Into<String>, rate: Pricing) -> PricingTable
```

Adds the price of one model, or replaces it. Use the name the provider reports in its replies.

### rate_for

```rust,ignore
pub fn rate_for(&self, model: Option<&str>) -> Pricing
```

Returns the price of a model. An unknown name gets the default, and so does `None`.

### is_free

```rust,ignore
pub fn is_free(&self) -> bool
```

Returns `true` if the default and every listed price are zero.

## StopReason

Why a run ended without a result. A stopped run never contains an invented answer.

New reasons can be added in any version, so end a `match` with `_`.

| Case | What it means |
| --- | --- |
| `RoundsExhausted` | The model did not conclude within its calls. Raise the limit, or make the task smaller. |
| `RepairsExhausted` | Too many replies had the wrong form. Describe the result more clearly, or use a stronger model. |
| `WallClockExceeded` | The run took too long. Look for a slow tool or a slow model. |
| `StepCapReached` | The run recorded too many steps. |
| `TokenBudgetExhausted` | The run used all its tokens. Return less from your tools, or raise the limit. |
| `CostBudgetExhausted` | The run used all its money. |
| `LedgerDenied` | Your `SpendLedger` refused the next model call. The limit belongs to the caller and not to this run, so starting again does not help. |
| `Cancelled` | Someone decided to stop the run. No limit was reached. |

### is_budget

```rust,ignore
pub const fn is_budget(&self) -> bool
```

Returns `true` if the run stopped because of spending: tokens, cost or the ledger. The same run with the same limits would stop in the same place.

## Next steps

* [Budgets and honest stops](../../concepts/budgets.md)
* [Control spending](../../running/spending.md)
