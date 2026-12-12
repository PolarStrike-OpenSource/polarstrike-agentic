//! The limits of a run, what models cost, and why a run stopped.
//!
//! Every run has limits, even if you set none. Start with `Bounds::default()`. A limit on cost
//! works only if you declare prices, because the framework cannot know what a model costs. The
//! limit on tokens always works.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What one model costs, in millionths of your currency. A value of 10,000 is one cent.
///
/// ```
/// use polarstrike_agentic::bounds::Pricing;
///
/// // 2.50 per million sent tokens, 10.00 per million received tokens.
/// let pricing = Pricing::per_million(2_500_000, 10_000_000);
/// // 1,000 tokens sent and 1,000 received.
/// assert_eq!(pricing.cost_micros(1_000, 1_000), 2_500 + 10_000);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pricing {
    /// The price of 1,000 sent tokens.
    pub prompt_micros_per_1k: u64,
    /// The price of 1,000 received tokens.
    pub completion_micros_per_1k: u64,
    /// The price of 1,000 tokens that the provider read from its cache. Without a value the
    /// normal price applies, so a run can look more expensive than it was, never cheaper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_micros_per_1k: Option<u64>,
    /// The price of 1,000 tokens that the provider stored in its cache. Without a value the
    /// normal price applies. Many providers charge more than that, so set it if you use a prompt
    /// cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_micros_per_1k: Option<u64>,
}

impl Pricing {
    /// No cost at all. This is the default, and with it a limit on cost never stops a run.
    pub const FREE: Self = Self {
        prompt_micros_per_1k: 0,
        completion_micros_per_1k: 0,
        cache_read_micros_per_1k: None,
        cache_write_micros_per_1k: None,
    };

    /// Creates prices per 1,000 tokens: sent, then received.
    #[must_use]
    pub const fn per_1k(prompt_micros: u64, completion_micros: u64) -> Self {
        Self {
            prompt_micros_per_1k: prompt_micros,
            completion_micros_per_1k: completion_micros,
            cache_read_micros_per_1k: None,
            cache_write_micros_per_1k: None,
        }
    }

    /// Creates prices per million tokens, the way most price lists show them: sent, then
    /// received.
    #[must_use]
    pub const fn per_million(prompt_micros: u64, completion_micros: u64) -> Self {
        Self {
            prompt_micros_per_1k: prompt_micros / 1_000,
            completion_micros_per_1k: completion_micros / 1_000,
            cache_read_micros_per_1k: None,
            cache_write_micros_per_1k: None,
        }
    }

    /// Sets the prices per 1,000 tokens for reading from the cache of the provider and for
    /// writing to it.
    #[must_use]
    pub const fn with_cache_rates(mut self, read_micros: u64, write_micros: u64) -> Self {
        self.cache_read_micros_per_1k = Some(read_micros);
        self.cache_write_micros_per_1k = Some(write_micros);
        self
    }

    /// Sets the cache prices in the ratio Anthropic publishes: reading costs a tenth of a sent
    /// token, writing costs 1.25 times as much.
    ///
    /// Compare this with your own price list.
    ///
    /// ```
    /// use polarstrike_agentic::bounds::Pricing;
    ///
    /// // 3.00 per million sent tokens, so 0.30 read from the cache and 3.75 written to it.
    /// let pricing = Pricing::per_million(3_000_000, 15_000_000).with_anthropic_cache_rates();
    /// assert_eq!(pricing.cache_read_micros_per_1k, Some(300));
    /// assert_eq!(pricing.cache_write_micros_per_1k, Some(3_750));
    /// ```
    #[must_use]
    pub const fn with_anthropic_cache_rates(mut self) -> Self {
        self.cache_read_micros_per_1k = Some(self.prompt_micros_per_1k / 10);
        // Saturating, like every other arithmetic in this module: a plain `* 5` panics in
        // debug and wraps in release on an absurd prompt rate, and a wrapped write rate
        // under-bills, the direction that costs money rather than firing a false stop.
        self.cache_write_micros_per_1k = Some(self.prompt_micros_per_1k.saturating_mul(5) / 4);
        self
    }

    /// Returns the price for reading from the cache that is really used. It is the normal price
    /// if you did not set one.
    #[must_use]
    pub const fn effective_cache_read_micros_per_1k(&self) -> u64 {
        match self.cache_read_micros_per_1k {
            Some(rate) => rate,
            None => self.prompt_micros_per_1k,
        }
    }

    /// Returns the price for writing to the cache that is really used. It is the normal price if
    /// you did not set one.
    #[must_use]
    pub const fn effective_cache_write_micros_per_1k(&self) -> u64 {
        match self.cache_write_micros_per_1k {
            Some(rate) => rate,
            None => self.prompt_micros_per_1k,
        }
    }

    /// Calculates what a call costs. A count that is far too large gives the highest possible
    /// value and never an error.
    #[must_use]
    pub const fn cost_micros(&self, prompt_tokens: u64, completion_tokens: u64) -> u64 {
        self.cost_micros_cached(prompt_tokens, completion_tokens, 0, 0)
    }

    /// Calculates what a call costs, including the cache of the provider.
    ///
    /// The tokens of the cache are added to the sent tokens, because providers report them
    /// separately.
    #[must_use]
    pub const fn cost_micros_cached(
        &self,
        prompt_tokens: u64,
        completion_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
    ) -> u64 {
        let prompt = prompt_tokens.saturating_mul(self.prompt_micros_per_1k) / 1_000;
        let completion = completion_tokens.saturating_mul(self.completion_micros_per_1k) / 1_000;
        let read =
            cache_read_tokens.saturating_mul(self.effective_cache_read_micros_per_1k()) / 1_000;
        let write =
            cache_write_tokens.saturating_mul(self.effective_cache_write_micros_per_1k()) / 1_000;
        prompt
            .saturating_add(completion)
            .saturating_add(read)
            .saturating_add(write)
    }

    /// Returns `true` if every price is zero. Then a limit on cost cannot stop a run.
    #[must_use]
    pub const fn is_free(&self) -> bool {
        self.prompt_micros_per_1k == 0
            && self.completion_micros_per_1k == 0
            && self.effective_cache_read_micros_per_1k() == 0
            && self.effective_cache_write_micros_per_1k() == 0
    }
}

/// Prices for several models, and one for every model you did not list.
///
/// You need it when a run can switch models. You pay for the model that answered, not for the
/// one you asked for. Use your highest price as the default, so that an unexpected model never
/// looks cheap.
///
/// ```
/// use polarstrike_agentic::bounds::{Pricing, PricingTable};
///
/// // Millionths of your currency per million tokens: sent, then received.
/// let table = PricingTable::flat(Pricing::per_million(3_000_000, 15_000_000))
///     .with_model("small-model", Pricing::per_million(250_000, 1_250_000));
///
/// assert_eq!(table.rate_for(Some("small-model")).cost_micros(1_000_000, 0), 250_000);
/// // A model without a price of its own gets the default, never zero.
/// assert_eq!(table.rate_for(Some("swapped-by-a-gateway")).cost_micros(1_000_000, 0), 3_000_000);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PricingTableRepr")]
pub struct PricingTable {
    /// The price of every model that is not listed.
    pub default: Pricing,
    /// The listed prices, by the name of the model in its replies.
    pub by_model: BTreeMap<String, Pricing>,
}

/// The two shapes [`PricingTable`] deserializes from: its own table form, and a bare
/// [`Pricing`], the shape configurations carried before per-model pricing existed,
/// which loads as a table with only a default. Untagged, so this compat shim requires a
/// self-describing format (JSON, the crate's persistence format, is one).
#[derive(Deserialize)]
#[serde(untagged)]
enum PricingTableRepr {
    Table {
        default: Pricing,
        #[serde(default)]
        by_model: BTreeMap<String, Pricing>,
    },
    Flat(Pricing),
}

impl From<PricingTableRepr> for PricingTable {
    fn from(repr: PricingTableRepr) -> Self {
        match repr {
            PricingTableRepr::Table { default, by_model } => Self { default, by_model },
            PricingTableRepr::Flat(default) => Self {
                default,
                by_model: BTreeMap::new(),
            },
        }
    }
}

impl PricingTable {
    /// Everything is free. This is the default.
    pub const FREE: Self = Self {
        default: Pricing::FREE,
        by_model: BTreeMap::new(),
    };

    /// Creates a table in which every model has the same price.
    #[must_use]
    pub const fn flat(rate: Pricing) -> Self {
        Self {
            default: rate,
            by_model: BTreeMap::new(),
        }
    }

    /// Adds the price of one model, or replaces it. Use the name the provider reports in its
    /// replies.
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>, rate: Pricing) -> Self {
        self.by_model.insert(model.into(), rate);
        self
    }

    /// Returns the price of a model. An unknown name gets the default, and so does `None`.
    #[must_use]
    pub fn rate_for(&self, model: Option<&str>) -> Pricing {
        model
            .and_then(|id| self.by_model.get(id).copied())
            .unwrap_or(self.default)
    }

    /// Returns `true` if the default and every listed price are zero.
    #[must_use]
    pub fn is_free(&self) -> bool {
        self.default.is_free() && self.by_model.values().all(Pricing::is_free)
    }
}

/// The limits of one run. Start from `Bounds::default()` and change what you need.
///
/// A limit of zero on model calls, time, tokens or cost stops the run before the first model
/// call. Tokens and cost can go over their limit by the call that was already running, never by
/// a second one.
///
/// If you write down every field in your own code, a limit added in a later version does not
/// compile until you choose a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    /// How many times the model may be called. Default: 8.
    pub max_model_rounds: u32,
    /// How many tools may run. Default: 5. After that the model is asked to conclude.
    pub max_tool_invocations: u32,
    /// How many replies may have the wrong form. Default: 2.
    pub max_repairs: u32,
    /// How long the run may work. Default: 120 seconds.
    pub wall_clock: Duration,
    /// How many steps the run may record. Default: 40.
    pub max_steps: u32,
    /// How large one tool result may be. Default: 2,000 bytes. A larger one is replaced by a
    /// marked preview.
    pub tool_result_cap_bytes: usize,
    /// How large one reply may be. Default: 32 MiB. A larger one is refused like a reply in the
    /// wrong form. It is not cut, because half a reply can mean something else.
    #[serde(default = "default_max_reply_bytes")]
    pub max_reply_bytes: usize,
    /// How many tokens the run may use, sent and received. Default: 250,000.
    #[serde(default = "default_max_total_tokens")]
    pub max_total_tokens: u64,
    /// What the run may cost, in millionths of your currency. Default: 5,000,000, which is 5.00.
    /// It needs prices.
    #[serde(default = "default_max_cost_micros")]
    pub max_cost_micros: u64,
    /// What the models cost. Default: free.
    #[serde(default)]
    pub pricing: PricingTable,
}

fn default_max_total_tokens() -> u64 {
    250_000
}

fn default_max_reply_bytes() -> usize {
    // Mirrors the transport-side `MAX_RESPONSE_BYTES`: far above any real completion (a
    // 128k-token reply is under 1 MiB) while still a bound a supervisor can reason about.
    32 * 1024 * 1024
}

/// The default cumulative spend ceiling, see [`Bounds::max_cost_micros`].
///
/// `pub(crate)` so the session can tell a ceiling the consumer *chose* from the one they
/// simply inherited: only the first is worth warning about when nothing prices the tokens.
pub(crate) const DEFAULT_MAX_COST_MICROS: u64 = 5_000_000;

fn default_max_cost_micros() -> u64 {
    DEFAULT_MAX_COST_MICROS
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            max_model_rounds: 8,
            max_tool_invocations: 5,
            max_repairs: 2,
            wall_clock: Duration::from_secs(120),
            max_steps: 40,
            tool_result_cap_bytes: 2_000,
            max_reply_bytes: default_max_reply_bytes(),
            max_total_tokens: default_max_total_tokens(),
            max_cost_micros: default_max_cost_micros(),
            pricing: PricingTable::FREE,
        }
    }
}

impl Bounds {
    /// Returns `true` if the limit on cost can stop a run. It cannot if no price is set.
    ///
    /// Ask this in a test. A limit that cannot work looks the same as one that was not reached.
    #[must_use]
    pub fn cost_ceiling_is_enforceable(&self) -> bool {
        !self.pricing.is_free()
    }

    /// Limits how many times the model is called. Invalid replies count too. The run stops with
    /// [`StopReason::RoundsExhausted`].
    ///
    /// Raise it when a task needs several lookups that depend on each other.
    #[must_use]
    pub const fn with_max_model_rounds(mut self, rounds: u32) -> Self {
        self.max_model_rounds = rounds;
        self
    }

    /// Limits how many tools may run. The run does not stop here. The model is asked to conclude
    /// with what it has.
    ///
    /// If one reply asks for more tools than are left, the first ones run, and the model is told
    /// which ones did not.
    #[must_use]
    pub const fn with_max_tool_invocations(mut self, invocations: u32) -> Self {
        self.max_tool_invocations = invocations;
        self
    }

    /// Limits how often the model may send a reply again because it had the wrong form. The
    /// count covers the whole run. The run stops with [`StopReason::RepairsExhausted`].
    ///
    /// With 0, the first invalid reply ends the run.
    #[must_use]
    pub const fn with_max_repairs(mut self, repairs: u32) -> Self {
        self.max_repairs = repairs;
        self
    }

    /// Limits how long the run may work. The run stops with [`StopReason::WallClockExceeded`].
    ///
    /// Set it below the time that your own caller is willing to wait.
    #[must_use]
    pub const fn with_wall_clock(mut self, wall_clock: Duration) -> Self {
        self.wall_clock = wall_clock;
        self
    }

    /// Limits how many steps the run may record. The run stops with
    /// [`StopReason::StepCapReached`].
    ///
    /// Raise it together with the limits on model and tool calls.
    #[must_use]
    pub const fn with_max_steps(mut self, steps: u32) -> Self {
        self.max_steps = steps;
        self
    }

    /// Limits the size of one tool result. A larger one is replaced by a marked preview, so the
    /// model knows that something is missing.
    #[must_use]
    pub const fn with_tool_result_cap_bytes(mut self, bytes: usize) -> Self {
        self.tool_result_cap_bytes = bytes;
        self
    }

    /// Sets the price for every model that has no price of its own. The limit on cost works from
    /// now on.
    #[must_use]
    pub const fn with_pricing(mut self, pricing: Pricing) -> Self {
        self.pricing.default = pricing;
        self
    }

    /// Replaces all prices.
    #[must_use]
    pub fn with_pricing_table(mut self, table: PricingTable) -> Self {
        self.pricing = table;
        self
    }

    /// Sets the price of one model. Use the name the provider reports in its replies.
    #[must_use]
    pub fn with_model_pricing(mut self, model: impl Into<String>, rate: Pricing) -> Self {
        self.pricing.by_model.insert(model.into(), rate);
        self
    }

    /// Limits the tokens of the whole run, sent and received. The run stops with
    /// [`StopReason::TokenBudgetExhausted`].
    ///
    /// Every model call sends the conversation again, so a long run uses more tokens than it
    /// seems.
    #[must_use]
    pub const fn with_max_total_tokens(mut self, tokens: u64) -> Self {
        self.max_total_tokens = tokens;
        self
    }

    /// Limits the size of one reply. A larger one counts as a reply in the wrong form.
    #[must_use]
    pub const fn with_max_reply_bytes(mut self, bytes: usize) -> Self {
        self.max_reply_bytes = bytes;
        self
    }

    /// Limits what the run may cost, in millionths of your currency. The run stops with
    /// [`StopReason::CostBudgetExhausted`].
    ///
    /// It does nothing until you set a price with [`with_pricing`](Self::with_pricing) or
    /// [`with_pricing_table`](Self::with_pricing_table).
    #[must_use]
    pub const fn with_max_cost_micros(mut self, micros: u64) -> Self {
        self.max_cost_micros = micros;
        self
    }
}

/// Why a run ended without a result. A stopped run never contains an invented answer.
///
/// New reasons can be added in any version, so end a `match` with `_`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum StopReason {
    /// The model did not conclude within its calls. Raise the limit, or make the task smaller.
    RoundsExhausted,
    /// Too many replies had the wrong form. Describe the result more clearly, or use a stronger
    /// model.
    RepairsExhausted,
    /// The run took too long. Look for a slow tool or a slow model.
    WallClockExceeded,
    /// The run recorded too many steps.
    StepCapReached,
    /// The run used all its tokens. Return less from your tools, or raise the limit.
    TokenBudgetExhausted,
    /// The run used all its money.
    CostBudgetExhausted,
    /// Your `SpendLedger` refused the next model call. The limit belongs to the caller and not
    /// to this run, so starting again does not help.
    LedgerDenied,
    /// Someone decided to stop the run. No limit was reached.
    Cancelled,
}

impl StopReason {
    /// Returns `true` if the run stopped because of spending: tokens, cost or the ledger. The
    /// same run with the same limits would stop in the same place.
    #[must_use]
    pub const fn is_budget(&self) -> bool {
        matches!(
            self,
            Self::TokenBudgetExhausted | Self::CostBudgetExhausted | Self::LedgerDenied
        )
    }
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::LedgerDenied => "spend ledger denied the next model call",
            Self::RoundsExhausted => "model rounds exhausted",
            Self::RepairsExhausted => "protocol repairs exhausted",
            Self::WallClockExceeded => "wall clock exceeded",
            Self::StepCapReached => "step cap reached",
            Self::TokenBudgetExhausted => "token budget exhausted",
            Self::CostBudgetExhausted => "cost budget exhausted",
            Self::Cancelled => "given up by its driver",
        };
        f.write_str(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_cost_ceiling_is_pinned_to_an_absolute_number() {
        // Already pinned indirectly - `Bounds::default().max_cost_micros` is asserted
        // against this same literal - but named here so the constant itself appears in the
        // sweep that requires every ceiling to be pinned. An indirect pin is a real pin and
        // an unreadable one: nothing connects the field's literal back to the constant.
        //
        // $5 of accrued cost for a run that sets no ceiling of its own.
        assert_eq!(DEFAULT_MAX_COST_MICROS, 5_000_000);
    }

    #[test]
    fn declared_cache_rates_are_what_billing_uses() {
        // `with_cache_rates` is the explicit sibling of `with_anthropic_cache_rates`, for a
        // rate card whose ratios are not Anthropic's. It had no test: the derived helper was
        // covered, the explicit one, the honest path, since the helper's own docs say to
        // verify the ratios against your own card, was not.
        //
        // Asserting the ARITHMETIC rather than the fields, because a setter that stores a
        // value billing never reads is the failure worth catching.
        let pricing = Pricing::per_1k(1_000, 2_000).with_cache_rates(50, 4_000);
        assert_eq!(pricing.effective_cache_read_micros_per_1k(), 50);
        assert_eq!(pricing.effective_cache_write_micros_per_1k(), 4_000);

        // 1,000 prompt @1,000 + 1,000 completion @2,000 + 10,000 read @50 + 1,000 write @4,000
        assert_eq!(
            pricing.cost_micros_cached(1_000, 1_000, 10_000, 1_000),
            1_000 + 2_000 + 500 + 4_000
        );

        // A declared rate of zero is a real declaration, not "unset". It must bill nothing
        // rather than falling back to the prompt rate.
        let free_reads = Pricing::per_1k(1_000, 2_000).with_cache_rates(0, 0);
        assert_eq!(free_reads.effective_cache_read_micros_per_1k(), 0);
        assert_eq!(free_reads.cost_micros_cached(0, 0, 10_000, 10_000), 0);
    }

    #[test]
    fn deriving_cache_rates_from_an_absurd_prompt_rate_saturates() {
        // This module opens with "Saturating throughout: a budget check must never wrap or
        // panic on an absurd token count reported by a misbehaving endpoint." The derived
        // write rate multiplied by 5 without saturating: a panic in debug, a silent wrap in
        // release, and a wrapped write rate UNDER-bills, which is the direction that costs
        // real money rather than firing a false stop.
        let derived = Pricing::per_1k(u64::MAX / 2, 1_000).with_anthropic_cache_rates();
        assert_eq!(derived.cache_write_micros_per_1k, Some(u64::MAX / 4));
        assert_eq!(derived.cache_read_micros_per_1k, Some(u64::MAX / 2 / 10));

        // And the whole cost path stays finite under every absurd input at once.
        let cost = Pricing::per_1k(u64::MAX, u64::MAX)
            .with_anthropic_cache_rates()
            .cost_micros_cached(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
        assert!(cost > 0, "an absurd bill is still a number, not a crash");
    }

    #[test]
    fn pricing_converts_vendor_rates_and_saturates() {
        let pricing = Pricing::per_million(2_500_000, 10_000_000);
        assert_eq!(pricing.prompt_micros_per_1k, 2_500);
        assert_eq!(pricing.completion_micros_per_1k, 10_000);
        assert_eq!(pricing.cost_micros(1_000, 1_000), 12_500);
        assert_eq!(pricing.cost_micros(0, 0), 0);
        // Realistic magnitudes are exact.
        assert_eq!(
            pricing.cost_micros(1_000_000, 200_000),
            2_500_000 + 2_000_000
        );
        // A misbehaving endpoint reporting an absurd count must not wrap or panic. The
        // multiply saturates and the divide then shrinks it, so the result is large-but-
        // finite rather than u64::MAX, the property that matters is that it is far above
        // any real ceiling and arrived without wrapping.
        let absurd = pricing.cost_micros(u64::MAX, u64::MAX);
        assert!(
            absurd > u64::from(u32::MAX),
            "absurd cost collapsed to {absurd}"
        );
        assert!(absurd < u64::MAX);

        assert!(Pricing::FREE.is_free());
        assert_eq!(Pricing::FREE.cost_micros(1_000_000, 1_000_000), 0);
        assert!(!pricing.is_free());
        assert_eq!(Pricing::default(), Pricing::FREE);
        assert!(Pricing::per_1k(1, 0).prompt_micros_per_1k == 1);
        assert!(!Pricing::per_1k(0, 1).is_free());
    }

    #[test]
    fn every_default_bound_is_pinned_to_the_number_it_actually_is() {
        // `Bounds::default()` IS the security posture for every consumer who does not
        // override it, and eight of these ten could be multiplied by a thousand with the
        // whole suite staying green. The tests that exist drive the bounds they SET
        // themselves; almost nothing asserted what an un-overridden run is actually allowed
        // to do.
        //
        // The consequence of each is written beside it, because that is what makes changing
        // one a decision instead of a typo. If you are editing a number here, the diff is
        // the review.
        let bounds = Bounds::default();

        // Eight model rounds and five tool calls: the ceiling on a runaway loop, and so on
        // the bill it can run up before the run stops itself.
        assert_eq!(bounds.max_model_rounds, 8);
        assert_eq!(bounds.max_tool_invocations, 5);
        // Two repair strikes before an honest stop, rather than an unbounded argument with
        // a model that cannot produce the shape.
        assert_eq!(bounds.max_repairs, 2);
        // Two minutes of wall clock, inclusive.
        assert_eq!(bounds.wall_clock, Duration::from_secs(120));
        // Forty recorded steps: the growth bound on the trail a pathological loop can write.
        assert_eq!(bounds.max_steps, 40);
        // 2 KB of any single tool result reaches the transcript, the rest is truncated with
        // a marker. This is the one that decides whether a hostile tool can flood context.
        assert_eq!(bounds.tool_result_cap_bytes, 2_000);
        // 32 MiB of model reply accepted before it is a violation.
        assert_eq!(bounds.max_reply_bytes, 32 * 1024 * 1024);
        // 250k cumulative tokens and $5.00 of declared spend per run. The cost ceiling only
        // bites when `Pricing` is declared, see the module docs, and the token one always
        // does.
        assert_eq!(bounds.max_total_tokens, 250_000);
        assert_eq!(bounds.max_cost_micros, 5_000_000);
        // And free pricing by default, so an undeclared rate bills at a DECLARED zero rather
        // than silently at whatever the vendor charges.
        assert!(bounds.pricing.is_free());

        // Exhaustive by construction, for the same reason its graph twin now is: that one
        // pinned four of seven fields for a release, and a test that checks a subset checks
        // it perfectly. A new field fails to compile here until it is pinned above.
        let Bounds {
            max_model_rounds: _,
            max_tool_invocations: _,
            max_repairs: _,
            wall_clock: _,
            max_steps: _,
            tool_result_cap_bytes: _,
            max_reply_bytes: _,
            max_total_tokens: _,
            max_cost_micros: _,
            pricing: _,
        } = Bounds::default();
    }

    #[test]
    fn bounds_builders_set_the_spend_ceilings() {
        let bounds = Bounds::default()
            .with_pricing(Pricing::per_1k(3, 4))
            .with_max_total_tokens(99)
            .with_max_cost_micros(7)
            .with_max_reply_bytes(1_024);
        assert_eq!(bounds.pricing, PricingTable::flat(Pricing::per_1k(3, 4)));
        assert_eq!(bounds.max_total_tokens, 99);
        assert_eq!(bounds.max_cost_micros, 7);
        assert_eq!(bounds.max_reply_bytes, 1_024);
        // The defaults are real numbers, not "unbounded".
        let default = Bounds::default();
        assert_eq!(default.max_total_tokens, 250_000);
        assert_eq!(default.max_cost_micros, 5_000_000);
        assert_eq!(default.max_reply_bytes, 32 * 1024 * 1024);
        assert!(default.pricing.is_free());
    }

    #[test]
    fn every_bounds_field_is_reachable_through_a_builder_without_a_struct_literal() {
        // Guards the semver posture: the envelope has grown before (the spend ceilings
        // landed with serde defaults) and will grow again. If any field lacks a builder,
        // consumers fall back to full struct literals, and the next field addition
        // becomes a source break for them. This test goes red the day a field exists
        // that this chain does not cover in a visible way: extend both together.
        let bounds = Bounds::default()
            .with_max_model_rounds(11)
            .with_max_tool_invocations(12)
            .with_max_repairs(13)
            .with_wall_clock(Duration::from_secs(14))
            .with_max_steps(15)
            .with_tool_result_cap_bytes(16)
            .with_max_reply_bytes(17)
            .with_max_total_tokens(18)
            .with_max_cost_micros(19)
            .with_pricing(Pricing::per_1k(20, 21))
            .with_model_pricing("served", Pricing::per_1k(22, 23));
        let expected = Bounds {
            max_model_rounds: 11,
            max_tool_invocations: 12,
            max_repairs: 13,
            wall_clock: Duration::from_secs(14),
            max_steps: 15,
            tool_result_cap_bytes: 16,
            max_reply_bytes: 17,
            max_total_tokens: 18,
            max_cost_micros: 19,
            pricing: PricingTable::flat(Pricing::per_1k(20, 21))
                .with_model("served", Pricing::per_1k(22, 23)),
        };
        // Whole-value equality: a builder that sets the wrong field, or a field with no
        // builder at all, fails here rather than in a consumer's diff.
        assert_eq!(bounds, expected);
    }

    #[test]
    fn bounds_deserialize_without_the_spend_fields() {
        // A configuration written before the spend ceilings existed still loads, with the
        // documented defaults filled in.
        let json = r#"{
            "max_model_rounds": 3, "max_tool_invocations": 2, "max_repairs": 1,
            "wall_clock": {"secs": 30, "nanos": 0}, "max_steps": 10,
            "tool_result_cap_bytes": 500
        }"#;
        let bounds: Bounds = serde_json::from_str(json).unwrap();
        assert_eq!(bounds.max_model_rounds, 3);
        assert_eq!(bounds.max_total_tokens, 250_000);
        assert_eq!(bounds.max_cost_micros, 5_000_000);
        assert_eq!(bounds.max_reply_bytes, 32 * 1024 * 1024);
        assert!(bounds.pricing.is_free());
        // And it round-trips.
        let round_tripped: Bounds = serde_json::from_str(&serde_json::to_string(&bounds).unwrap())
            .expect("bounds round trip");
        assert_eq!(round_tripped, bounds);
    }

    #[test]
    fn a_pricing_table_resolves_the_served_model_and_falls_back_to_its_default() {
        // The lookup rule the session's cost accrual stands on: a known model id gets
        // its own rate; an unknown id AND an unreported model both get the default,
        // never zero, because a zero fallback would disable the cost ceiling for
        // exactly the model a fallback chain or gateway remap sprang on the run.
        let table =
            PricingTable::flat(Pricing::per_1k(1, 2)).with_model("large", Pricing::per_1k(30, 40));
        assert_eq!(table.rate_for(Some("large")), Pricing::per_1k(30, 40));
        assert_eq!(table.rate_for(Some("unknown")), Pricing::per_1k(1, 2));
        assert_eq!(table.rate_for(None), Pricing::per_1k(1, 2));
        assert!(!table.is_free());
        // A later insert for the same id replaces, not shadows.
        let table = table.with_model("large", Pricing::per_1k(5, 6));
        assert_eq!(table.rate_for(Some("large")), Pricing::per_1k(5, 6));

        assert!(PricingTable::FREE.is_free());
        assert_eq!(PricingTable::default(), PricingTable::FREE);
        // "Free" means EVERY rate is free: a free default with one priced override can
        // still accrue, so it must not report as free.
        assert!(
            !PricingTable::flat(Pricing::FREE)
                .with_model("m", Pricing::per_1k(1, 1))
                .is_free()
        );
    }

    #[test]
    fn a_flat_pricing_value_still_deserializes_as_a_table_with_only_a_default() {
        // Configurations and persisted bounds written before per-model pricing existed
        // carry a bare `Pricing` object in the `pricing` field; they must keep loading,
        // as a table where that one rate is the default.
        let json = r#"{
            "max_model_rounds": 3, "max_tool_invocations": 2, "max_repairs": 1,
            "wall_clock": {"secs": 30, "nanos": 0}, "max_steps": 10,
            "tool_result_cap_bytes": 500,
            "pricing": {"prompt_micros_per_1k": 5, "completion_micros_per_1k": 7}
        }"#;
        let bounds: Bounds = serde_json::from_str(json).unwrap();
        assert_eq!(bounds.pricing, PricingTable::flat(Pricing::per_1k(5, 7)));
        // The table form, with per-model overrides, round-trips losslessly.
        let with_overrides = bounds.with_model_pricing("large", Pricing::per_1k(30, 40));
        let round_tripped: Bounds =
            serde_json::from_str(&serde_json::to_string(&with_overrides).unwrap())
                .expect("pricing table round trip");
        assert_eq!(round_tripped, with_overrides);
    }

    #[test]
    fn every_stop_reason_renders_and_classifies() {
        // The fourth column is the WIRE TOKEN, and it is here rather than only in
        // `tests/wire_compatibility.rs` for a reason the exhaustive match below makes
        // structural: `tests/` is an external crate, and an external crate cannot match a
        // `#[non_exhaustive]` enum without a wildcard. So the token table over there can go
        // one variant stale and still pass, exactly as this table did when `LedgerDenied`
        // landed. In here, a new variant cannot compile until its token is pinned.
        let all = [
            (
                StopReason::RoundsExhausted,
                "model rounds exhausted",
                false,
                "RoundsExhausted",
            ),
            (
                StopReason::RepairsExhausted,
                "protocol repairs exhausted",
                false,
                "RepairsExhausted",
            ),
            (
                StopReason::WallClockExceeded,
                "wall clock exceeded",
                false,
                "WallClockExceeded",
            ),
            (
                StopReason::StepCapReached,
                "step cap reached",
                false,
                "StepCapReached",
            ),
            (
                StopReason::TokenBudgetExhausted,
                "token budget exhausted",
                true,
                "TokenBudgetExhausted",
            ),
            (
                StopReason::CostBudgetExhausted,
                "cost budget exhausted",
                true,
                "CostBudgetExhausted",
            ),
            // Added when the spend ledger landed, and this table did not notice for a
            // release. Its twin in `graph::session` was two variants stale at the same time.
            (
                StopReason::LedgerDenied,
                "spend ledger denied the next model call",
                true,
                "LedgerDenied",
            ),
            // A decision, not a ceiling - and `is_budget` is FALSE, which is the half that
            // matters at runtime: a consumer routing a budget stop escalates or re-plans,
            // and a cancelled run needs neither.
            (
                StopReason::Cancelled,
                "given up by its driver",
                false,
                "Cancelled",
            ),
        ];
        for (reason, text, is_budget, token) in all {
            assert_eq!(reason.to_string(), text);
            assert_eq!(reason.is_budget(), is_budget, "{reason:?}");
            // Every variant survives a serde round trip (checkpoints carry them).
            let json = serde_json::to_string(&reason).unwrap();
            assert_eq!(serde_json::from_str::<StopReason>(&json).unwrap(), reason);
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::json!(token),
                "the wire token consumers branch on changed"
            );
        }

        // Distinct, because the stop reason is what an operator reads to decide whether to
        // raise a budget, retry, or escalate - two that read the same send them the wrong
        // way. The graph's twin asserted this and this one did not.
        let rendered: std::collections::BTreeSet<String> = all
            .iter()
            .map(|(reason, _, _, _)| reason.to_string())
            .collect();
        assert_eq!(rendered.len(), all.len(), "two reasons render identically");

        // Exhaustive by construction. A new variant fails to compile HERE, and the fix is to
        // add it to the table above - which is the step both of these tables skipped when
        // `LedgerDenied` was added. Nothing else in the suite would have said so: a table
        // that lists six of seven passes every assertion it makes.
        for (reason, _, _, _) in all {
            match reason {
                StopReason::RoundsExhausted
                | StopReason::RepairsExhausted
                | StopReason::WallClockExceeded
                | StopReason::StepCapReached
                | StopReason::TokenBudgetExhausted
                | StopReason::CostBudgetExhausted
                | StopReason::LedgerDenied
                | StopReason::Cancelled => {}
            }
        }
    }
}
