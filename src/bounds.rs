//! Hard budgets: every session runs bounded, and exhaustion is an honest outcome.
//!
//! Each ceiling closes a different runaway:
//!
//! | Ceiling | Bounds what | On exhaustion |
//! |---|---|---|
//! | [`max_model_rounds`](Bounds::max_model_rounds) | model calls | stop |
//! | [`max_tool_invocations`](Bounds::max_tool_invocations) | tool calls | **nudge**, then the model may still finish |
//! | [`max_repairs`](Bounds::max_repairs) | protocol violations | stop |
//! | [`wall_clock`](Bounds::wall_clock) | elapsed time | stop |
//! | [`max_steps`](Bounds::max_steps) | audit-trail growth | stop |
//! | [`max_reply_bytes`](Bounds::max_reply_bytes) | one model reply's size | **violation** → bounded repair |
//! | [`max_total_tokens`](Bounds::max_total_tokens) | cumulative tokens | stop |
//! | [`max_cost_micros`](Bounds::max_cost_micros) | cumulative spend | stop |
//!
//! Round and tool ceilings bound the *shape* of a run; the token and cost ceilings bound
//! its *bill*. They are not redundant: eight rounds of a 200k-token context is a very
//! different invoice from eight rounds of a short one, and only the token ceiling sees the
//! difference.
//!
//! **Cost enforcement requires declared [`Pricing`].** The framework cannot know what a
//! model costs, so with the default (free) [`PricingTable`] the accrued cost is zero and
//! [`max_cost_micros`](Bounds::max_cost_micros) never fires. That is stated plainly rather
//! than hidden behind a plausible default, because a budget that silently does not apply is
//! worse than no budget at all. Token bounding always applies.
//!
//! **Cost accrues at the rate of the model each reply reports serving it**, not the model
//! the configuration names: a fallback chain or a gateway remap changes the server mid-run,
//! and billing the configured rate would misprice every round after the switch. A served
//! model with no entry in the [`PricingTable`] bills at the table's required default,
//! failing *closed* to a real rate, because failing open to zero would switch the cost
//! ceiling off exactly when a fallback springs an unpriced model on the run.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What one model's tokens cost, in micro-units of currency (1/1,000,000 of a unit,
/// millionths of a dollar, so `10_000` is one US cent) per 1,000 tokens.
///
/// Rates are per 1,000 tokens because that is how every vendor publishes them, and the
/// unit is micro-currency because per-token prices are far below the precision of an
/// integer cent and floating-point money in a budget check is a defect waiting to happen.
///
/// ```
/// use polarstrike_agentic::bounds::Pricing;
///
/// // $2.50 per 1M prompt tokens, $10.00 per 1M completion tokens.
/// let pricing = Pricing::per_million(2_500_000, 10_000_000);
/// // 1,000 prompt + 1,000 completion tokens.
/// assert_eq!(pricing.cost_micros(1_000, 1_000), 2_500 + 10_000);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pricing {
    /// Micro-currency per 1,000 prompt tokens.
    pub prompt_micros_per_1k: u64,
    /// Micro-currency per 1,000 completion tokens.
    pub completion_micros_per_1k: u64,
    /// Micro-currency per 1,000 prompt tokens **served from the provider's prompt cache**.
    ///
    /// `None`, the default, bills a cache read at the full
    /// [`prompt_micros_per_1k`](Self::prompt_micros_per_1k) rate. That is deliberately the
    /// expensive reading. A rate this crate guessed too low would let a run overspend a
    /// ceiling it was told to respect; billing a discount nobody declared is the one error
    /// that costs real money. Declare the discount with
    /// [`with_cache_rates`](Self::with_cache_rates), or, for the ratios Anthropic
    /// publishes, [`with_anthropic_cache_rates`](Self::with_anthropic_cache_rates).
    ///
    /// Skipped when unset rather than written as `null`, so a pricing policy stored before
    /// cache rates existed round-trips through this version byte-identically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_micros_per_1k: Option<u64>,
    /// Micro-currency per 1,000 prompt tokens **written to** the provider's prompt cache.
    ///
    /// A cache write typically costs *more* than an ordinary prompt token (Anthropic
    /// charges a 25% premium for a 5-minute entry). `None` bills at the plain prompt rate,
    /// which here under-bills rather than over-bills, the asymmetry is unavoidable, and
    /// it is why the write rate is worth declaring even though the read rate is the one
    /// that saves money.
    ///
    /// Skipped when unset, as [`cache_read_micros_per_1k`](Self::cache_read_micros_per_1k).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_micros_per_1k: Option<u64>,
}

impl Pricing {
    /// Free: the default. Accrued cost is always zero, so a cost ceiling never fires.
    pub const FREE: Self = Self {
        prompt_micros_per_1k: 0,
        completion_micros_per_1k: 0,
        cache_read_micros_per_1k: None,
        cache_write_micros_per_1k: None,
    };

    /// Pricing from per-1,000-token rates.
    #[must_use]
    pub const fn per_1k(prompt_micros: u64, completion_micros: u64) -> Self {
        Self {
            prompt_micros_per_1k: prompt_micros,
            completion_micros_per_1k: completion_micros,
            cache_read_micros_per_1k: None,
            cache_write_micros_per_1k: None,
        }
    }

    /// Pricing from the per-1,000,000-token rates vendors publish.
    #[must_use]
    pub const fn per_million(prompt_micros: u64, completion_micros: u64) -> Self {
        Self {
            prompt_micros_per_1k: prompt_micros / 1_000,
            completion_micros_per_1k: completion_micros / 1_000,
            cache_read_micros_per_1k: None,
            cache_write_micros_per_1k: None,
        }
    }

    /// Declare what prompt-cache reads and writes cost, per 1,000 tokens.
    #[must_use]
    pub const fn with_cache_rates(mut self, read_micros: u64, write_micros: u64) -> Self {
        self.cache_read_micros_per_1k = Some(read_micros);
        self.cache_write_micros_per_1k = Some(write_micros);
        self
    }

    /// Apply the cache ratios Anthropic publishes: a read costs a **tenth** of a prompt
    /// token, a write to a 5-minute entry costs **1.25×** one.
    ///
    /// A convenience over [`with_cache_rates`](Self::with_cache_rates), derived from this
    /// pricing's own prompt rate, not a claim about any particular model's list price,
    /// and not applied for you. Verify it against the rate card you are billed under.
    ///
    /// ```
    /// use polarstrike_agentic::bounds::Pricing;
    ///
    /// // $3.00 per 1M prompt tokens → $0.30 per 1M cached, $3.75 per 1M written.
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

    /// The rate a cache **read** bills at: the declared one, or the prompt rate.
    #[must_use]
    pub const fn effective_cache_read_micros_per_1k(&self) -> u64 {
        match self.cache_read_micros_per_1k {
            Some(rate) => rate,
            None => self.prompt_micros_per_1k,
        }
    }

    /// The rate a cache **write** bills at: the declared one, or the prompt rate.
    #[must_use]
    pub const fn effective_cache_write_micros_per_1k(&self) -> u64 {
        match self.cache_write_micros_per_1k {
            Some(rate) => rate,
            None => self.prompt_micros_per_1k,
        }
    }

    /// The cost of `prompt_tokens` + `completion_tokens`, in micro-currency.
    ///
    /// Saturating throughout: a budget check must never wrap or panic on an absurd token
    /// count reported by a misbehaving endpoint.
    ///
    /// Prompt-cache traffic bills through
    /// [`cost_micros_cached`](Self::cost_micros_cached); this entry point prices a round
    /// that used no cache, and is equivalent to passing it two zeroes.
    #[must_use]
    pub const fn cost_micros(&self, prompt_tokens: u64, completion_tokens: u64) -> u64 {
        self.cost_micros_cached(prompt_tokens, completion_tokens, 0, 0)
    }

    /// The cost of one round including its prompt-cache traffic, in micro-currency.
    ///
    /// `cache_read_tokens` and `cache_write_tokens` are the counts the provider reports
    /// *alongside*, never inside, its ordinary prompt count, which is why they are
    /// summed rather than subtracted. Saturating throughout, as
    /// [`cost_micros`](Self::cost_micros).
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

    /// Whether any rate is set. `false` means [`cost_micros`](Self::cost_micros) is always
    /// zero and a cost ceiling cannot fire.
    ///
    /// A declared cache rate counts: pricing that bills only cached traffic is still
    /// pricing, and reporting it free would disable the ceiling for a run that spends.
    #[must_use]
    pub const fn is_free(&self) -> bool {
        self.prompt_micros_per_1k == 0
            && self.completion_micros_per_1k == 0
            && self.effective_cache_read_micros_per_1k() == 0
            && self.effective_cache_write_micros_per_1k() == 0
    }
}

/// Per-model rates over a required default: what each model a session may end up served
/// by costs, keyed by the model id replies report.
///
/// One session is not always one model, a fallback chain or a gateway remap changes the
/// server mid-run, so a single rate misprices every round after a switch. The key is the
/// model id *alone*, not a provider/model pair, because provider labels barely
/// discriminate: every OpenAI-compatible endpoint stamps the same provider name, and the
/// model id is the one value that actually distinguishes a cheap primary from an
/// expensive secondary.
///
/// The default is required by construction (the field always exists), so an unpriced
/// model can only ever bill at a *declared* rate, never silently at zero.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::bounds::{Pricing, PricingTable};
///
/// // Micro-currency per million tokens: prompt, then completion.
/// let table = PricingTable::flat(Pricing::per_million(3_000_000, 15_000_000))
///     .with_model("small-model", Pricing::per_million(250_000, 1_250_000));
///
/// assert_eq!(table.rate_for(Some("small-model")).cost_micros(1_000_000, 0), 250_000);
/// // A model nobody priced bills at the default, never at zero.
/// assert_eq!(table.rate_for(Some("swapped-by-a-gateway")).cost_micros(1_000_000, 0), 3_000_000);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PricingTableRepr")]
pub struct PricingTable {
    /// The rate applied when the served model has no dedicated entry, including when
    /// the reply reported no model at all.
    pub default: Pricing,
    /// Rates for specific models, keyed by the model id replies report (which may be a
    /// model the configuration never named).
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
    /// Every model free, the default. Cost accrual is disabled, so a cost ceiling
    /// cannot fire (see the module docs on why that is stated rather than papered over).
    pub const FREE: Self = Self {
        default: Pricing::FREE,
        by_model: BTreeMap::new(),
    };

    /// A table with only a default: every model bills at `rate`. This is the shape the
    /// single-rate [`Bounds::with_pricing`] API produces.
    #[must_use]
    pub const fn flat(rate: Pricing) -> Self {
        Self {
            default: rate,
            by_model: BTreeMap::new(),
        }
    }

    /// Add or replace the rate for one model id, as replies report it.
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>, rate: Pricing) -> Self {
        self.by_model.insert(model.into(), rate);
        self
    }

    /// The rate for the model a reply reported. An unknown id, and a reply that
    /// reported no model at all, bills at the default: failing closed to a real rate,
    /// because failing open to zero would disable the cost ceiling exactly when a
    /// fallback or gateway remap serves a model nobody priced, which is the one moment
    /// the ceiling exists for.
    #[must_use]
    pub fn rate_for(&self, model: Option<&str>) -> Pricing {
        model
            .and_then(|id| self.by_model.get(id).copied())
            .unwrap_or(self.default)
    }

    /// Whether *every* rate in the table is free, no round can accrue cost, so a cost
    /// ceiling cannot fire. A free default with a priced override is not free.
    #[must_use]
    pub fn is_free(&self) -> bool {
        self.default.is_free() && self.by_model.values().all(Pricing::is_free)
    }
}

/// The budget envelope for one session. Defaults are production-proven values from the
/// framework's first consumer (a SOC investigation engine), conservative enough for an
/// autonomous security workload, loose enough for real multi-step reasoning.
///
/// Every field has a `with_*` builder, so configuration composes from
/// `Bounds::default()` without a struct literal, a future ceiling is then an additive
/// change for every consumer instead of a source break. The fields stay `pub` (and the
/// struct exhaustive) on purpose: bounds are plain data, and a consumer that writes a
/// full literal is opting into a compile error when the envelope grows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    /// Maximum model calls before the session stops.
    pub max_model_rounds: u32,
    /// Maximum tool invocations; past this the session nudges the model to finish with
    /// the evidence it already has (it does not stop, finishing is still possible).
    pub max_tool_invocations: u32,
    /// Maximum protocol-violation repairs before the session stops.
    pub max_repairs: u32,
    /// Wall-clock ceiling for the whole session.
    pub wall_clock: Duration,
    /// Maximum recorded steps (growth bound: a pathological loop cannot unbound the
    /// audit trail).
    pub max_steps: u32,
    /// Byte cap on any single tool result entering the prompt; over-cap payloads are
    /// replaced by an explicit truncation marker, never silently clipped.
    pub tool_result_cap_bytes: usize,
    /// Byte cap on one model reply entering the session (default 32 MiB, mirroring the
    /// transport's response cap). An over-cap reply is a **protocol violation** routed
    /// through bounded repair, never a truncation. Truncation would be worse than
    /// refusal: a clipped reply can still parse, and parse to a *different* action than
    /// the model produced (a cut-off JSON string can close early and change the tool or
    /// its input), silently swapping the dispatched action. Refusing keeps the failure
    /// honest, and repeated violations exhaust [`max_repairs`](Bounds::max_repairs)
    /// and stop the session.
    #[serde(default = "default_max_reply_bytes")]
    pub max_reply_bytes: usize,
    /// Cumulative prompt + completion tokens across the whole session. Reaching it stops
    /// the session with [`StopReason::TokenBudgetExhausted`].
    ///
    /// This is the ceiling that bounds the *bill* rather than the *shape*: a per-call
    /// `ChatParams::max_tokens` (client ring) caps one completion and says
    /// nothing about a loop that makes eight of them over a growing transcript.
    #[serde(default = "default_max_total_tokens")]
    pub max_total_tokens: u64,
    /// Cumulative spend ceiling in micro-currency. Reaching it stops the session with
    /// [`StopReason::CostBudgetExhausted`].
    ///
    /// **Only enforceable when [`pricing`](Bounds::pricing) is declared**, with the
    /// default free table the accrued cost is zero and this never fires.
    #[serde(default = "default_max_cost_micros")]
    pub max_cost_micros: u64,
    /// What the models serving this session cost: per-model rates over a required
    /// default, resolved per round by the model id each reply reports. Defaults to
    /// [`PricingTable::FREE`], which disables cost accrual and therefore cost
    /// enforcement.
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
    /// Whether the cost ceiling can actually fire.
    ///
    /// `false` means [`max_cost_micros`](Bounds::max_cost_micros) is inert: with
    /// [`PricingTable::FREE`], the default, every round accrues zero cost, so the ceiling
    /// never fires however low it is set. A ceiling that cannot fire looks exactly like one
    /// that has not fired yet, which is the whole reason this is worth asking rather than
    /// assuming. The token ceiling always applies and is the one to set when you have no
    /// rates.
    ///
    /// The doc on `max_cost_micros` has always said as much in prose. Its graph twin,
    /// `GraphBounds::cost_ceiling_is_enforceable`,
    /// gained the predicate first and this did not, the same one-side-of-two asymmetry that
    /// predicate exists to expose.
    #[must_use]
    pub fn cost_ceiling_is_enforceable(&self) -> bool {
        !self.pricing.is_free()
    }

    /// Replace the model-round ceiling.
    #[must_use]
    pub const fn with_max_model_rounds(mut self, rounds: u32) -> Self {
        self.max_model_rounds = rounds;
        self
    }

    /// Replace the tool-invocation budget (past it the session nudges, not stops).
    #[must_use]
    pub const fn with_max_tool_invocations(mut self, invocations: u32) -> Self {
        self.max_tool_invocations = invocations;
        self
    }

    /// Replace the protocol-repair ceiling.
    #[must_use]
    pub const fn with_max_repairs(mut self, repairs: u32) -> Self {
        self.max_repairs = repairs;
        self
    }

    /// Replace the wall-clock ceiling for the whole session.
    #[must_use]
    pub const fn with_wall_clock(mut self, wall_clock: Duration) -> Self {
        self.wall_clock = wall_clock;
        self
    }

    /// Replace the recorded-step cap.
    #[must_use]
    pub const fn with_max_steps(mut self, steps: u32) -> Self {
        self.max_steps = steps;
        self
    }

    /// Replace the per-tool-result byte cap (see
    /// [`tool_result_cap_bytes`](Bounds::tool_result_cap_bytes)).
    #[must_use]
    pub const fn with_tool_result_cap_bytes(mut self, bytes: usize) -> Self {
        self.tool_result_cap_bytes = bytes;
        self
    }

    /// Declare the default rate, what every model bills at unless
    /// [`with_model_pricing`](Bounds::with_model_pricing) names it, enabling cost
    /// accrual and the [`max_cost_micros`](Bounds::max_cost_micros) ceiling. Per-model
    /// overrides already on the table are kept, so this composes with
    /// `with_model_pricing` in either order.
    #[must_use]
    pub const fn with_pricing(mut self, pricing: Pricing) -> Self {
        self.pricing.default = pricing;
        self
    }

    /// Replace the whole pricing table (the default rate and every per-model rate).
    #[must_use]
    pub fn with_pricing_table(mut self, table: PricingTable) -> Self {
        self.pricing = table;
        self
    }

    /// Add or replace the rate for one model id on the current table, keyed as replies
    /// report it, a fallback chain or a gateway remap can serve a model the
    /// configuration never named, and this is the rate that round then bills at.
    #[must_use]
    pub fn with_model_pricing(mut self, model: impl Into<String>, rate: Pricing) -> Self {
        self.pricing.by_model.insert(model.into(), rate);
        self
    }

    /// Replace the cumulative token ceiling.
    #[must_use]
    pub const fn with_max_total_tokens(mut self, tokens: u64) -> Self {
        self.max_total_tokens = tokens;
        self
    }

    /// Replace the per-reply byte cap (see [`max_reply_bytes`](Bounds::max_reply_bytes)).
    #[must_use]
    pub const fn with_max_reply_bytes(mut self, bytes: usize) -> Self {
        self.max_reply_bytes = bytes;
        self
    }

    /// Replace the cumulative cost ceiling (micro-currency). Requires declared pricing
    /// ([`with_pricing`](Bounds::with_pricing) or
    /// [`with_pricing_table`](Bounds::with_pricing_table)) to have any effect.
    #[must_use]
    pub const fn with_max_cost_micros(mut self, micros: u64) -> Self {
        self.max_cost_micros = micros;
        self
    }
}

/// Why a session stopped without finishing. Always an honest signal, the framework
/// never fabricates a conclusion on exhaustion; consumers decide the fallback (park for
/// human review, run a deterministic floor, retry elsewhere).
///
/// `#[non_exhaustive]` because this set grows with the budget envelope, every new
/// ceiling brings a new reason, so consumer `match`es carry a wildcard arm instead of
/// breaking on each addition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum StopReason {
    /// The model did not finish within `max_model_rounds` calls.
    RoundsExhausted,
    /// The model violated the action protocol more than `max_repairs` times.
    RepairsExhausted,
    /// The session exceeded its wall-clock ceiling.
    WallClockExceeded,
    /// The recorded-step cap was reached.
    StepCapReached,
    /// Cumulative tokens reached [`Bounds::max_total_tokens`].
    TokenBudgetExhausted,
    /// Accrued cost reached [`Bounds::max_cost_micros`].
    CostBudgetExhausted,
    /// A `SpendLedger` refused the next model call.
    ///
    /// The only ceiling in the crate that is **not** per-run. Every other reason here names
    /// a limit this run reached; this one names a limit the *caller* reached, across however
    /// many runs it has made. A thousand runs each finishing inside a $5 ceiling spend
    /// $5,000, and every one of them honestly reports itself within budget, nothing else in
    /// the crate outlives a run to notice.
    ///
    /// The ledger's own explanation is a driver note in the audit trail immediately before
    /// the stop, and reaches a streaming driver as
    /// `RunnerEvent::LedgerDenied`.
    LedgerDenied,
    /// The driver gave the run up. **No ceiling was reached.**
    ///
    /// Every other reason here names a limit something reached. This one names a decision:
    /// an operator pressed stop, a supervisor cancelled the workflow, a deployment is
    /// draining. [`AgenticSession::stop_now`](crate::session::AgenticSession::stop_now)
    /// exists for exactly that and is documented as an *honest* stop, and until this
    /// variant there was nothing honest to hand it. A driver giving up had to claim a budget
    /// it had not spent, so a trail could not tell a cancelled run from an exhausted one, and
    /// [`is_budget`](StopReason::is_budget) answered `true` for a run that spent nothing.
    ///
    /// Dropping the run future is still the way to *stop* work. It is immediate, where any
    /// polled flag waits for the current round. This is how you say so afterwards: the
    /// session was borrowed, so it outlives the dropped future, and `stop_now` puts the
    /// decision in the trail. Without it a cancelled run and a crashed process are
    /// indistinguishable to whoever reads it later.
    ///
    /// **That the session outlives the future is a property of how you drive the run, not of
    /// this crate.** It holds for `Runner::run`, which borrows a session you own. It does
    /// *not* hold for `AgenticBuilder::run` or `AgenticRunner::run`: both own the session they
    /// build, so dropping the future drops it too and there is nothing left to say this on.
    /// Use `AgenticBuilder::assemble`, which hands the session and the runner back as two
    /// halves, the builder's whole assembly, driven by your own loop.
    ///
    /// (Named in backticks rather than linked: this is a kernel module, and those three live
    /// behind the `client` feature, so a link here does not resolve in the kernel-only
    /// rustdoc build.)
    Cancelled,
}

impl StopReason {
    /// Whether this stop was caused by a *spend* ceiling (tokens or cost) rather than by
    /// the shape of the run. Consumers route these differently: a spend stop usually means
    /// escalate or re-plan, not retry with the same budget.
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
