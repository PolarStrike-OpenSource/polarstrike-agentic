//! Durable step records: the audit trail an autonomous run leaves behind.
//!
//! A run that cannot be attributed cannot be compared, and a run that cannot be compared
//! cannot be improved, so a [`StepRecord`] carries not just *what happened* but *what
//! produced it*: the [`Attribution`] of the model and provider that actually served the
//! round, and the [`prompt_version`](StepRecord::prompt_version) the session ran under.
//!
//! "Actually served" is the load-bearing word. A configured model and an executed model are
//! different facts, and a fallback chain makes them differ silently, which is why the
//! attribution travels with the reply from the adapter rather than being copied from
//! configuration.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which model actually produced a reply, and through which provider adapter.
///
/// Recorded from what the transport reports, never from what was configured: a fallback
/// chain, a gateway that silently remaps a deprecated model id, or a load-balanced pool can
/// all serve a round with something other than the requested model. The run record is the
/// oracle for "what ran"; a settings screen is not.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::step::Attribution;
///
/// let served = Attribution::new("llama3.2", "ollama");
/// assert_eq!(served.to_string(), "ollama/llama3.2");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    /// The model id that actually served the reply, as the endpoint reported it (falling
    /// back to the requested id when the endpoint reports none).
    pub model: String,
    /// The provider adapter that served it, `Provider::id` (client ring).
    pub provider: String,
}

impl Attribution {
    /// An attribution for `model` served by `provider`.
    pub fn new(model: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            provider: provider.into(),
        }
    }
}

impl std::fmt::Display for Attribution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// What kind of step a record describes.
///
/// `#[non_exhaustive]` because the audit taxonomy is grow-prone: kinds are added as the
/// kernel learns to record new facts (attribution changes and output-scanner hits already
/// arrived as `Note` refinement candidates), so consumer `match`es carry a wildcard arm
/// rather than breaking on each addition. Serde still rejects an unknown kind loudly,
/// leniency here is about matching, never about accepting records this version cannot name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StepKind {
    /// A tool invocation with its input and (bounded) evidence.
    Invoke,
    /// The finishing action with the validated outcome payload.
    Finish,
    /// A framework note: an output-scanner hit, a change of serving model, an abandoned
    /// turn, or a stop.
    ///
    /// **Not** a repair or a budget nudge, despite what this line said until it was
    /// checked. Both of those push a `Message::user` into the transcript and emit no step
    /// at all, so the absence of a `Note` is not evidence that a run needed neither, the
    /// trail is silent about them either way. If you need repairs in your audit record,
    /// count them from [`Usage`] or drive the session by hand.
    Note,
}

/// One recorded step. Emitted by the session as it advances; the driver persists them
/// (database, log, anywhere), the kernel never does IO.
///
/// The record has grown three times since it shipped (`attribution`, then
/// `prompt_version`, then run identity and a timestamp, all under `#[serde(default)]` so
/// persisted rows survive) and will grow again. Two
/// construction styles are supported on purpose: [`StepRecord::new`] plus `with_*` for
/// fixtures and replay harnesses that want immunity to that growth, and the full struct
/// literal, the fields stay `pub` and the struct exhaustive, for persistence layers
/// that *want* a compile error the day the audit schema gains a field they do not store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    /// Monotonic sequence within the session, starting at 1.
    pub seq: u32,
    /// The step kind.
    pub kind: StepKind,
    /// The tool name on [`StepKind::Invoke`] steps (`None` otherwise), so consumers can
    /// map their own step taxonomies without parsing titles.
    pub tool: Option<String>,
    /// Short human-readable title (e.g. `Tool: rule_history`).
    pub title: String,
    /// The action input, when there was one.
    pub input: Option<Value>,
    /// The (bounded) evidence or outcome payload, when there was one.
    pub evidence: Option<Value>,
    /// A one-line note on what the step established.
    pub note: Option<String>,
    /// Where the step came from (e.g. `model`, `model+tool`, `framework`).
    pub source: String,
    /// How long the step took, when the driver reported it.
    pub duration: Option<Duration>,
    /// The model and provider in force when this step was emitted, when the driver
    /// reported one. `None` for steps emitted before the first model reply.
    #[serde(default)]
    pub attribution: Option<Attribution>,
    /// The prompt version the session ran under
    /// ([`SessionConfig::prompt_version`](crate::session::SessionConfig::prompt_version)).
    /// Denormalized onto every step on purpose: a persisted step row that carries its own
    /// prompt version is what makes a behavioral regression bisectable without a join.
    #[serde(default)]
    pub prompt_version: Option<String>,
    /// Which run emitted this step, `Caller::run_id`,
    /// stamped by the driver.
    ///
    /// [`seq`](StepRecord::seq) is monotonic *within one session* and restarts at 1, so
    /// two runs sharing a recorder interleave records carrying the same numbers. Without a
    /// run id the resulting trail cannot be separated back into the runs that produced it,
    /// which is the difference between an audit trail and a pile of lines.
    ///
    /// `None` when the step was emitted outside a driver that stamps it, a session driven
    /// by hand, or a fixture. Optional rather than required because the kernel that emits
    /// records has no authority object: identity belongs to the driver, and pretending
    /// otherwise would put a `Caller` into the sans-IO core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The realm the run acted for, when scoped
    /// (`Caller::realm`).
    ///
    /// **Serializes as `realm`.** It briefly did not: the `tenant` -> `realm` rename kept
    /// `#[serde(rename = "tenant")]` so that already-written trails would keep loading. That
    /// reasoning holds once a version is published and stops holding before it is, the crate
    /// has never been released, so the only thing the old wire name protected was a
    /// compatibility that had no one on the other side of it, at the cost of a field whose
    /// Rust name and JSON key disagree forever. Changed while it is free. Pinned by
    /// `tests/wire_compatibility.rs`; see `STABILITY.md` section 2 for the migration note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm: Option<String>,
    /// The principal the run acted as, when known
    /// (`Caller::principal`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    /// When the step was persisted: milliseconds since the Unix epoch.
    ///
    /// [`duration`](StepRecord::duration) says how long a step *took*; nothing said when it
    /// happened, so records could not be ordered across runs or correlated with anything
    /// outside the crate. Stamped by the driver because the sans-IO kernel has no clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<u64>,
    /// Which delegated child loop wrote this step, `None` for the run's own loop, otherwise
    /// the name of the `DelegateTool` that drove it.
    ///
    /// **`seq` is unique per session, not per run**, and a delegate drives a session of its
    /// own under the *parent's* caller. So a recorder shared between a run and the delegate
    /// it calls, which is the natural reading of
    /// `DelegateTool::with_recorder`, “persist the
    /// child's step records too”, took a `seq` 1 from each with the same `run_id` on both.
    /// The identity fields removed exactly this ambiguity between two runs; it survived
    /// inside one run across two loops.
    ///
    /// The joinable key is `(run_id, scope, seq)`, the same shape
    /// `NodeRecord::scope` uses for nested graphs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// Wall-clock milliseconds since the Unix epoch, or `None` if the host clock is set before
/// 1970.
///
/// `None` rather than a panic or a zero: a clock this wrong is the host's problem, and an
/// audit record with an honestly absent timestamp is better than one asserting the run
/// happened at the epoch.
///
/// Lives beside the records rather than in one driver because BOTH drivers stamp: `Runner`
/// for [`StepRecord`] and `GraphRunner` for
/// `NodeRecord`. It was private to the session runner while the
/// graph's trail carried no timestamp at all.
///
/// `#[cfg(feature = "client")]` because both callers are drivers, and both drivers live in
/// the client ring. That is not an accident of layering: the kernel is defined not to have a
/// clock, it is why [`StepRecord::stamped`] takes a timestamp rather than reading one, so
/// a kernel-only build has nothing to call this and compiling it there is dead weight.
#[cfg(feature = "client")]
pub(crate) fn unix_millis() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
}

impl StepRecord {
    /// Stamp the run's identity and the wall-clock time onto this record.
    ///
    /// Called by the driver on the way to the `Recorder`,
    /// because identity and time are driver facts: the sans-IO kernel holds no `Caller`
    /// and has no clock. Any argument that is `None` leaves that field unset rather than
    /// writing a placeholder, an unattributed record should read as unattributed.
    #[must_use]
    pub fn stamped(
        mut self,
        run_id: Option<&str>,
        realm: Option<&str>,
        principal: Option<&str>,
        recorded_at_ms: Option<u64>,
    ) -> Self {
        self.run_id = run_id.map(str::to_string);
        self.realm = realm.map(str::to_string);
        self.principal = principal.map(str::to_string);
        self.recorded_at_ms = recorded_at_ms;
        self
    }

    /// Mark which delegated child loop wrote this step. Framework-managed: a
    /// `DelegateTool` sets it on the run it drives.
    ///
    /// Gated on `client` because the only thing that stamps a step is the runner, as it
    /// persists each transition, and the runner is gated the same way. Without the gate this is dead code in a
    /// `--no-default-features` build, which the crate's own clippy gate treats as an error,
    /// and rightly: a `pub(crate)` method nothing can call is either a mistake or a leftover.
    #[cfg(feature = "client")]
    pub(crate) fn within(mut self, scope: Option<&str>) -> Self {
        self.scope = scope.map(str::to_string);
        self
    }

    /// A record with the three facts every step has, its sequence number, kind and
    /// title, and everything optional unset. `source` starts empty (meaning
    /// unattributed) rather than guessing an origin a fixture never stated; set it with
    /// [`with_source`](StepRecord::with_source).
    #[must_use]
    pub fn new(seq: u32, kind: StepKind, title: impl Into<String>) -> Self {
        Self {
            seq,
            kind,
            tool: None,
            title: title.into(),
            input: None,
            evidence: None,
            note: None,
            source: String::new(),
            duration: None,
            attribution: None,
            prompt_version: None,
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        }
    }

    /// Name the tool this step invoked.
    #[must_use]
    pub fn with_tool(mut self, tool: impl Into<String>) -> Self {
        self.tool = Some(tool.into());
        self
    }

    /// Attach the action input.
    #[must_use]
    pub fn with_input(mut self, input: Value) -> Self {
        self.input = Some(input);
        self
    }

    /// Attach the (bounded) evidence or outcome payload.
    #[must_use]
    pub fn with_evidence(mut self, evidence: Value) -> Self {
        self.evidence = Some(evidence);
        self
    }

    /// Attach the one-line note on what the step established.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// State where the step came from (e.g. `model`, `model+tool`, `framework`).
    #[must_use]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// Record how long the step took.
    #[must_use]
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// Record the model and provider in force when the step was emitted.
    #[must_use]
    pub fn with_attribution(mut self, attribution: Attribution) -> Self {
        self.attribution = Some(attribution);
        self
    }

    /// Record the prompt version the session ran under.
    #[must_use]
    pub fn with_prompt_version(mut self, version: impl Into<String>) -> Self {
        self.prompt_version = Some(version.into());
        self
    }
}

/// Token, cost and effort accounting across a session.
///
/// # Examples
///
/// ```
/// use polarstrike_agentic::step::Usage;
///
/// let usage = Usage {
///     prompt_tokens: 1_200,
///     completion_tokens: 300,
///     ..Usage::ZERO
/// };
/// assert_eq!(usage.total_tokens(), 1_500);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens across all model calls (as reported by the provider).
    pub prompt_tokens: u64,
    /// Completion tokens across all model calls.
    pub completion_tokens: u64,
    /// Model calls made **by this session's own loop**.
    ///
    /// Not a count of every model call the run caused: a tool that drives a child session
    /// reports its spend through [`merge_spend`](Usage::merge_spend), which folds the bill
    /// and leaves this alone. Ceilings on this field mean "how many times may this loop go
    /// round", which is a different question from what the run cost.
    pub model_rounds: u32,
    /// Tool invocations made.
    pub tool_invocations: u32,
    /// Milliseconds spent awaiting the model, summed across all rounds.
    /// (`serde(default)` keeps checkpoints from before this field deserializing.)
    #[serde(default)]
    pub model_time_ms: u64,
    /// Latency of the FIRST model round (ms), the closest honest "time to first
    /// response" for non-streaming providers. 0 until the first round lands.
    #[serde(default)]
    pub first_response_ms: u64,
    /// Milliseconds spent executing tools, summed across all invocations.
    #[serde(default)]
    pub tool_time_ms: u64,
    /// Accrued spend in micro-currency, from
    /// [`Bounds::pricing`](crate::bounds::Bounds::pricing). Zero when pricing is
    /// undeclared, cost telemetry is only as real as the rates it was given.
    #[serde(default)]
    pub cost_micros: u64,
    /// Tokens attributable to rounds answered from a
    /// `ResponseCache` (client ring), the original call's
    /// counts, reported for visibility and **excluded** from
    /// [`prompt_tokens`](Usage::prompt_tokens), [`completion_tokens`](Usage::completion_tokens)
    /// and [`cost_micros`](Usage::cost_micros).
    ///
    /// Kept separate because those three are gated against hard ceilings: charging a cache
    /// hit would make a cached run exhaust its budget sooner than an uncached one.
    #[serde(default)]
    pub cached_tokens: u64,
    /// Prompt tokens the **provider** served from its own prompt cache, summed across
    /// rounds.
    ///
    /// Not to be confused with [`cached_tokens`](Usage::cached_tokens), which is the
    /// opposite case in every respect that matters. A response-cache hit means the call
    /// never happened and nothing was billed, so it is excluded from spend. A prompt-cache
    /// read means the call *did* happen and was billed, at a discount, but billed. It is
    /// therefore counted in [`total_tokens`](Usage::total_tokens) and gated like any other
    /// spend; exempting it would let a long cached run walk straight through the ceiling
    /// it was given.
    ///
    /// Providers report these *alongside* their ordinary prompt count rather than inside
    /// it, which is why this is a separate field and not a subset of
    /// [`prompt_tokens`](Usage::prompt_tokens).
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Prompt tokens the provider **wrote into** its prompt cache, summed across rounds.
    /// Billed, usually at a premium, and gated, see
    /// [`cache_read_tokens`](Usage::cache_read_tokens).
    #[serde(default)]
    pub cache_write_tokens: u64,
}

impl Usage {
    /// A usage with nothing spent, `Default` in a `const` context.
    ///
    /// `Usage::default()` is not `const`, so a `const fn` constructor that wants an empty
    /// one (like [`ToolOutcome::new`](crate::session::ToolOutcome::new)) cannot call it.
    pub const ZERO: Self = Self {
        prompt_tokens: 0,
        completion_tokens: 0,
        model_rounds: 0,
        tool_invocations: 0,
        model_time_ms: 0,
        first_response_ms: 0,
        tool_time_ms: 0,
        cost_micros: 0,
        cached_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };

    /// Fold another run's **spend** into this one, saturating: tokens, cache traffic, cost,
    /// and the time spent earning them.
    ///
    /// For work a run caused but did not do in its own loop, a
    /// `DelegateTool` driving a child session is the
    /// case this exists for. That child's tokens are on the same invoice, and before this
    /// they reached no ceiling at all: a parent with a 250k-token budget that delegated five
    /// times could spend 1.25M and report almost none of it.
    ///
    /// **[`model_rounds`](Usage::model_rounds) and
    /// [`tool_invocations`](Usage::tool_invocations) are deliberately NOT merged.** Those two
    /// count the shape of *this* loop, and their ceilings mean "how many times may this
    /// session go round", folding a child's rounds in would stop a parent early for work it
    /// did in one turn, which is not what the consumer configured. The bill is shared; the
    /// loop shape is not. `Bounds` already draws that line, calling `max_total_tokens` "the
    /// ceiling that bounds the *bill* rather than the *shape*".
    pub const fn merge_spend(&mut self, other: &Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cost_micros = self.cost_micros.saturating_add(other.cost_micros);
        self.model_time_ms = self.model_time_ms.saturating_add(other.model_time_ms);
        self.tool_time_ms = self.tool_time_ms.saturating_add(other.tool_time_ms);
    }

    /// What was spent between `earlier` and `self`, this usage minus that one, field by
    /// field, saturating.
    ///
    /// For anything that consumes usage incrementally and must not charge the same tokens
    /// twice: a `SpendLedger` is handed this rather than a
    /// cumulative total precisely so it needs no per-run state of its own.
    ///
    /// **Saturating, and that is not defensive padding.** `Usage` is restored from
    /// checkpoints and summed across nodes, so `earlier` can legitimately exceed `self`
    /// after a resume from a checkpoint written later than the mark. Wrapping there would
    /// produce a near-`u64::MAX` delta and a spend ledger would refuse every subsequent run
    /// for that realm. A saturating zero says "nothing new since the mark", which is both
    /// true and safe.
    ///
    /// [`first_response_ms`](Usage::first_response_ms) is **not** differenced. It is a
    /// latency reading of one round, not a running total, so subtracting two of them would
    /// produce a number with no meaning. It is carried through as `self`'s value.
    #[must_use]
    pub const fn since(&self, earlier: &Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_sub(earlier.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_sub(earlier.completion_tokens),
            model_rounds: self.model_rounds.saturating_sub(earlier.model_rounds),
            tool_invocations: self
                .tool_invocations
                .saturating_sub(earlier.tool_invocations),
            model_time_ms: self.model_time_ms.saturating_sub(earlier.model_time_ms),
            first_response_ms: self.first_response_ms,
            tool_time_ms: self.tool_time_ms.saturating_sub(earlier.tool_time_ms),
            cost_micros: self.cost_micros.saturating_sub(earlier.cost_micros),
            cached_tokens: self.cached_tokens.saturating_sub(earlier.cached_tokens),
            cache_read_tokens: self
                .cache_read_tokens
                .saturating_sub(earlier.cache_read_tokens),
            cache_write_tokens: self
                .cache_write_tokens
                .saturating_sub(earlier.cache_write_tokens),
        }
    }

    /// Total tokens actually spent this run, saturating: prompt + completion + both kinds
    /// of prompt-cache traffic. Excludes [`cached_tokens`](Usage::cached_tokens) alone.
    /// This is the figure the spend ceilings gate.
    #[must_use]
    pub const fn total_tokens(&self) -> u64 {
        self.prompt_tokens
            .saturating_add(self.completion_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    /// Every token the run's transcript consumed, spent or served from cache. The figure
    /// for capacity planning, as against [`total_tokens`](Usage::total_tokens), which is
    /// the figure for billing.
    #[must_use]
    pub const fn observed_tokens(&self) -> u64 {
        self.total_tokens().saturating_add(self.cached_tokens)
    }

    /// What fraction of this run's prompt traffic the provider served from its cache, as
    /// a percentage, 0 when there was no prompt traffic at all.
    ///
    /// The number to watch when tuning where cache breakpoints sit: a loop that re-reads
    /// a large stable prefix every round should climb toward 100, and a figure that stays
    /// near zero across a long run means the prefix is not stable and the writes are
    /// being paid for nothing.
    #[must_use]
    pub const fn cache_hit_percent(&self) -> u64 {
        // In `u128`, and not because the inputs are large. Saturating `u64` arithmetic is the
        // right answer for a COUNT and the wrong one for a RATIO: `read * 100` saturates once
        // `read` passes about 1.8e17, and a saturated numerator over an unsaturated
        // denominator reports a fully-cached run as 1%. Counts come off a restored
        // checkpoint, which is whatever a file says, and this module already treats that as
        // hostile input in three other places.
        //
        // Neither operation can overflow `u128`: the widest is `u64::MAX * 100`, and the
        // quotient is at most 100, so the cast back is exact.
        let served = self.prompt_tokens as u128 + self.cache_read_tokens as u128;
        if served == 0 {
            return 0;
        }
        (self.cache_read_tokens as u128 * 100 / served) as u64
    }
}

#[cfg(test)]
mod tests {
    /// The cache figure an operator tunes breakpoints against, and it had no test at all,
    /// a public accessor with real arithmetic in it: a saturating add, a zero guard, and an
    /// integer division that truncates.
    #[test]
    fn the_cache_hit_percentage_divides_by_what_was_served_not_by_what_was_billed() {
        let usage = |prompt: u64, read: u64| Usage {
            prompt_tokens: prompt,
            cache_read_tokens: read,
            ..Usage::default()
        };

        // No prompt traffic at all: 0, not a division by zero.
        assert_eq!(Usage::default().cache_hit_percent(), 0);
        // Everything paid for, nothing cached.
        assert_eq!(usage(1_000, 0).cache_hit_percent(), 0);
        // Three quarters served from cache - the denominator is prompt + read, the tokens
        // the prefix actually cost to serve. Dividing by `prompt_tokens` alone would report
        // 300% here, and dividing by `total_tokens` would fold completion tokens into a
        // figure about the PROMPT.
        assert_eq!(usage(250, 750).cache_hit_percent(), 75);
        // Fully cached.
        assert_eq!(usage(0, 900).cache_hit_percent(), 100);
        // Truncation is downward, so the figure never overstates the saving.
        assert_eq!(usage(2, 1).cache_hit_percent(), 33);
        // An absurd restored figure. This is the case that found the defect: the numerator
        // was a `saturating_mul(100)` in `u64`, which pins at `u64::MAX` once the cache read
        // passes ~1.8e17 while the denominator keeps growing - so a fully-cached run reported
        // ONE percent. Counts arrive from a checkpoint file, and this module already treats
        // that input as hostile in three other places.
        assert_eq!(
            usage(0, u64::MAX).cache_hit_percent(),
            100,
            "a saturated numerator over an unsaturated denominator inverts the reading"
        );
        assert_eq!(usage(u64::MAX, u64::MAX).cache_hit_percent(), 50);
    }

    use super::*;

    #[test]
    fn every_step_kind_wire_token_is_pinned() {
        // `StepKind` is `#[non_exhaustive]`, so `tests/wire_compatibility.rs` - an external
        // crate - cannot match it exhaustively and cannot be forced to stay complete. Its
        // table over there lists three kinds and would keep passing at three of four.
        //
        // These tokens are inside every stored step record, so a rename does not fail: it
        // makes yesterday's audit trail unreadable.
        let all = [
            (StepKind::Invoke, "invoke"),
            (StepKind::Finish, "finish"),
            (StepKind::Note, "note"),
        ];
        for (kind, token) in all {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(token),
                "StepKind wire token changed"
            );
            assert_eq!(
                serde_json::from_value::<StepKind>(serde_json::json!(token)).unwrap(),
                kind
            );
        }
        let distinct: std::collections::BTreeSet<&str> =
            all.iter().map(|(_, token)| *token).collect();
        assert_eq!(distinct.len(), all.len(), "two kinds share a wire token");

        // Exhaustive by construction - a new kind fails to compile until it is pinned above.
        for (kind, _) in all {
            match kind {
                StepKind::Invoke | StepKind::Finish | StepKind::Note => {}
            }
        }
    }
    use serde_json::json;

    #[test]
    fn attribution_renders_provider_over_model_and_round_trips() {
        let attribution = Attribution::new("gpt-4o-mini", "openai");
        assert_eq!(attribution.to_string(), "openai/gpt-4o-mini");
        let json = serde_json::to_string(&attribution).unwrap();
        assert_eq!(
            serde_json::from_str::<Attribution>(&json).unwrap(),
            attribution
        );
        assert_eq!(Attribution::default(), Attribution::new("", ""));
    }

    #[test]
    fn usage_totals_saturate() {
        let usage = Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            ..Usage::default()
        };
        assert_eq!(usage.total_tokens(), 15);
        let absurd = Usage {
            prompt_tokens: u64::MAX,
            completion_tokens: u64::MAX,
            ..Usage::default()
        };
        assert_eq!(absurd.total_tokens(), u64::MAX);
        assert_eq!(Usage::default().total_tokens(), 0);
    }

    #[test]
    fn step_records_deserialize_without_the_attribution_fields() {
        // A step persisted before attribution existed still loads.
        let json = r#"{
            "seq": 1, "kind": "invoke", "tool": "lookup", "title": "Tool: lookup",
            "input": {"k": 1}, "evidence": {"rows": 2}, "note": null,
            "source": "model+tool", "duration": null
        }"#;
        let step: StepRecord = serde_json::from_str(json).unwrap();
        assert_eq!(step.seq, 1);
        assert_eq!(step.kind, StepKind::Invoke);
        assert!(step.attribution.is_none());
        assert!(step.prompt_version.is_none());

        // And a fully-populated record round-trips.
        let full = StepRecord {
            seq: 2,
            kind: StepKind::Finish,
            tool: None,
            title: "Finished".into(),
            input: None,
            evidence: Some(json!({"verdict": "good"})),
            note: Some("done".into()),
            source: "model".into(),
            duration: Some(Duration::from_millis(3)),
            attribution: Some(Attribution::new("m", "p")),
            prompt_version: Some("v3".into()),
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        };
        let round_tripped: StepRecord =
            serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(round_tripped, full);
    }

    #[test]
    fn the_constructor_chain_builds_the_same_record_as_the_full_literal() {
        // Guards the growth path of the durable audit record: the constructor exists so
        // a fixture or replay harness survives the NEXT field addition without a source
        // break. If a `with_*` sets the wrong field, or a new field gets no `with_*` and
        // silently defaults to something the literal does not, whole-value equality
        // against the exhaustive literal catches it here.
        let built = StepRecord::new(2, StepKind::Finish, "Finished")
            .with_tool("lookup")
            .with_input(json!({"k": 1}))
            .with_evidence(json!({"verdict": "good"}))
            .with_note("done")
            .with_source("model")
            .with_duration(Duration::from_millis(3))
            .with_attribution(Attribution::new("m", "p"))
            .with_prompt_version("v3");
        let literal = StepRecord {
            seq: 2,
            kind: StepKind::Finish,
            tool: Some("lookup".into()),
            title: "Finished".into(),
            input: Some(json!({"k": 1})),
            evidence: Some(json!({"verdict": "good"})),
            note: Some("done".into()),
            source: "model".into(),
            duration: Some(Duration::from_millis(3)),
            attribution: Some(Attribution::new("m", "p")),
            prompt_version: Some("v3".into()),
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        };
        assert_eq!(built, literal);
    }

    #[test]
    fn a_bare_constructed_record_keeps_the_persisted_wire_shape() {
        // The record is durable data: its serialized shape must not move, whichever way
        // it was built. A constructor that renamed a field, dropped one, or invented a
        // default serde does not write would corrupt every existing reader, so the bare
        // constructor's JSON is pinned field by field.
        let bare = StepRecord::new(1, StepKind::Note, "Session stopped");
        let value = serde_json::to_value(&bare).unwrap();
        assert_eq!(
            value,
            json!({
                "seq": 1,
                "kind": "note",
                "tool": null,
                "title": "Session stopped",
                "input": null,
                "evidence": null,
                "note": null,
                "source": "",
                "duration": null,
                "attribution": null,
                "prompt_version": null,
            })
        );
        // And it round-trips through the same shape.
        let read_back: StepRecord = serde_json::from_value(value).unwrap();
        assert_eq!(read_back, bare);
    }

    #[test]
    fn every_step_kind_round_trips_in_snake_case() {
        for (kind, text) in [
            (StepKind::Invoke, "\"invoke\""),
            (StepKind::Finish, "\"finish\""),
            (StepKind::Note, "\"note\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), text);
            assert_eq!(serde_json::from_str::<StepKind>(text).unwrap(), kind);
        }
    }
}
